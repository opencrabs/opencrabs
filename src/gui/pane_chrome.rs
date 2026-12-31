//! A pane's chrome and the split's geometry: the header and the × that closes
//! it, the dimmed composer of a pane that does not hold the keyboard, the
//! footer row, and the rules, bands and widths the split draws with.
//!
//! Every function here takes plain data. The pane walk in the crate root owns
//! the state and the listeners; this module only says what a pane looks like,
//! which is why the measure and the divider math can be tested without a
//! window.
//!
//! Moved out of the crate root (#2817 follow-up) as pure code motion: the
//! functions, their constants, their comments and the footer test module are
//! unchanged, only the module boundary is new. `SendOrigin`, which sat between
//! the footer and the dim composer, lives with the rest of the window's state
//! now (#3061): it gates sends, it does not draw a pane.

use gpui::{
    AnyElement, App, ClickEvent, CursorStyle, IntoElement, MouseButton, MouseDownEvent,
    SharedString, Window, div, prelude::*, px, relative, rgb, rgba,
};
use opencrabs::ui_core::card::{CARD_RADIUS, glass_fill};
use opencrabs::ui_core::pane_tree::DropHalf;
use opencrabs::ui_core::split;
use uuid::Uuid;

use std::sync::atomic::{AtomicU32, Ordering};

use crate::{Dashboard, PaneDrag, PaneGhost, logging, palette, transcript};

/// Whether the window-level footer row stands down (#2641). A split hands
/// that row to each pane, exactly as the terminal's status bar yields its
/// height in split view (#2575), so two footers never stack and the
/// window-wide pair can never contradict the pair the pane above is running.
pub(crate) fn window_footer_yields(pane_count: usize) -> bool {
    pane_count > 1
}

/// A pane's status row at its bottom edge (#2593): the fields the window
/// footer carries window-wide, scoped to the pane's own session. Unfocused
/// panes draw it muted and the focused one in the accent, so feedback stays
/// visible on every panel while the pane holding the keyboard stays the only
/// one at full strength.
/// What one chip of a pane's status row does when clicked (#3290).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(crate) enum PaneFooterPartKind {
    /// Live state with no door: the pane index, the working spinner, the
    /// plan progress.
    Plain,
    /// Opens `/models` for the pane's own session.
    Models,
    /// Opens `/cd` for the pane's own session.
    Directory,
    /// Opens the Seeker, from the right edge of the row.
    Seek,
}

/// One chip of a pane's status row (#3290).
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub(crate) struct PaneFooterPart {
    pub(crate) text: String,
    pub(crate) kind: PaneFooterPartKind,
}

/// A pane's status row at its bottom edge (#2593): the chips the window
/// footer carries, scoped to the pane's own session. Unfocused panes draw it
/// muted and the focused one in the accent, so feedback stays visible on
/// every panel while the pane holding the keyboard stays the only one at
/// full strength. A chip click means THAT pane: the click hands it the
/// keyboard and then opens its door, so `/models` and `/cd` resolve to the
/// pane under the pointer and never to whoever held the caret before
/// (#3290).
pub(crate) fn pane_footer(
    id: SharedString,
    session: Uuid,
    parts: Vec<PaneFooterPart>,
    focused: bool,
    entity: gpui::WeakEntity<Dashboard>,
) -> AnyElement {
    if parts.is_empty() {
        return div().into_any_element();
    }
    let color = if focused {
        palette::current().accent
    } else {
        palette::current().text_muted
    };
    let (left, seek): (Vec<PaneFooterPart>, Vec<PaneFooterPart>) = parts
        .into_iter()
        .partition(|part| part.kind != PaneFooterPartKind::Seek);
    div()
        .id(id)
        .flex()
        .flex_row()
        .flex_none()
        .items_center()
        // One line, and only one line: a long model name, roster or plan
        // label clipped the text at the window's edge and painted the rest
        // over the neighbouring pane. The row now clips and the text
        // ellipsizes inside it (#2620).
        .min_w_0()
        .max_w_full()
        .overflow_hidden()
        .gap_2()
        // The row sits inside the pane's 24 px corner, and at 8 px of padding
        // the arc reaches the first character. 12 px horizontal and 8 px
        // vertical clear the curve without turning the row into a toolbar.
        .px_3()
        .py_2()
        .text_xs()
        .whitespace_nowrap()
        .text_color(rgb(color))
        .border_t_1()
        .border_color(rgb(split_rule_color()))
        // Live state and the two session chips lead from the left edge; the
        // Seeker chip closes the row on the right, the way the window
        // footer's pill does (#3143, #3290).
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .gap_2()
                .children(left.into_iter().enumerate().flat_map(|(index, part)| {
                    // The separator is its own plain run, so a click never
                    // lands on the gap between two chips. Its id keeps it
                    // Stateful<Div> like every other run in the row: the
                    // chain below needs one item type, and the window
                    // footer's gap carries the same id for the same reason.
                    let gap = (index > 0).then(|| {
                        div()
                            .id(("pane-footer-gap", index))
                            .flex_none()
                            .child(SharedString::from("·"))
                    });
                    let cell = match part.kind {
                        PaneFooterPartKind::Plain => div()
                            .id(("pane-footer-part", index))
                            .flex_none()
                            .min_w_0()
                            .child(SharedString::from(part.text)),
                        PaneFooterPartKind::Models => div()
                            .id(("pane-footer-part", index))
                            .flex_none()
                            .rounded_sm()
                            .cursor_pointer()
                            .hover(|d| d.bg(rgb(palette::current().panel_hi)))
                            .on_click({
                                let entity = entity.clone();
                                move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
                                    let _ = entity.update(cx, |this, cx| {
                                        this.focus_pane(session, cx);
                                        this.open_models(None, Some(session), cx);
                                    });
                                }
                            })
                            .child(SharedString::from(part.text)),
                        PaneFooterPartKind::Directory => div()
                            .id(("pane-footer-part", index))
                            .flex_none()
                            .min_w_0()
                            .truncate()
                            .rounded_sm()
                            .cursor_pointer()
                            .hover(|d| d.bg(rgb(palette::current().panel_hi)))
                            .on_click({
                                let entity = entity.clone();
                                move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
                                    let _ = entity.update(cx, |this, cx| {
                                        this.focus_pane(session, cx);
                                        this.open_cd_picker(cx);
                                    });
                                }
                            })
                            .child(SharedString::from(part.text)),
                        // Partitioned to the right edge above; never here.
                        // The id keeps the arm's type the Stateful<Div> the
                        // reachable arms return.
                        PaneFooterPartKind::Seek => div().id(("pane-footer-part", index)),
                    };
                    gap.into_iter().chain(std::iter::once(cell))
                })),
        )
        .children(seek.into_iter().map(|part| {
            div()
                .id("pane-footer-seek")
                .flex_none()
                .rounded_sm()
                .cursor_pointer()
                .hover(|d| d.bg(rgb(palette::current().panel_hi)))
                .on_click({
                    let entity = entity.clone();
                    move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
                        let _ = entity.update(cx, |this, cx| {
                            this.focus_pane(session, cx);
                            this.open_finder(cx);
                        });
                    }
                })
                .child(SharedString::from(part.text))
        }))
        .into_any_element()
}

/// A pane's composer while another pane holds the keyboard (#2530): the draft
/// it keeps, dimmed and inert. Clicking it hands the keyboard to that pane, so
/// the next frame draws the real field in the same spot and the typed text
/// never lands in a pane the user is not looking at.
pub(crate) fn pane_composer_dim(
    draft: String,
    session: Uuid,
    is_chat: bool,
    entity: gpui::WeakEntity<Dashboard>,
) -> AnyElement {
    let empty = draft.trim().is_empty();
    let shown: SharedString = if empty {
        SharedString::from("Talk to the crab\u{2026}")
    } else {
        SharedString::from(draft.replace('\n', " "))
    };
    let color = if empty {
        palette::current().text_muted
    } else {
        palette::current().text
    };
    div()
        .id(SharedString::from(format!("pane-composer-{session}")))
        .flex()
        .flex_none()
        // A pane that does not own the keyboard still shows the draft of the
        // session it holds, and a long draft used to widen the whole pane
        // instead of staying inside it: `flex_none` with no width floor lets
        // the row refuse to shrink below its text, and the column grew with
        // it (#2688). The dim row is one line by definition, so it takes the
        // pane's width, clamps to it and ellipsises the rest.
        .w_full()
        .min_w_0()
        // The draft wraps here exactly as it wraps in the focused field
        // (#3003). It used to truncate, which needs a definite width on the
        // text child to draw its ellipsis: the child was a bare string, kept
        // its max-content width, and the pane's clip cut the line mid-word
        // with no ellipsis at all. The same text then wrapped correctly the
        // moment the pane took the keyboard, so one box held one draft in two
        // shapes. Same rem line box as the field (#3533), so the two states share a
        // line rhythm as well as a radius.
        .overflow_hidden()
        .line_height(gpui::rems(1.375))
        .min_h(px(44.))
        // The inset matches the focused field's own (#3114): both sides take
        // `CONVERSATION_INSET_REM`, so a draft does not shift sideways when
        // the keyboard leaves the pane. A uniform `p_3` here put this row at 12
        // while the real field sat on the conversation's column, which read as
        // one box in two positions.
        .px(transcript::conversation_inset())
        .py_3()
        // Same box, same height, same flat shape as the focused dock: the dim
        // row must not change shape when the keyboard leaves the pane (#2987).
        // The composer is a footer, not a card (#3112), so the dim state is a
        // footer too: the hairline on top is the seam, and there is no radius
        // to share because there is no radius at all.
        .bg(glass_fill(palette::current().panel))
        .border_t(px(1.))
        .border_color(rgb(palette::current().panel_hi))
        .opacity(0.55)
        .cursor(CursorStyle::IBeam)
        .text_size(gpui::rems(0.875))
        .text_color(rgb(color))
        .on_mouse_down(MouseButton::Left, move |_, _, cx: &mut App| {
            let _ = entity.update(cx, |this, cx| {
                this.pane_focus = if is_chat { None } else { Some(session) };
                // The next launch puts the caret back on this pane (#2675).
                this.persist_layout();
                this.refocus_screen();
                cx.notify();
            });
        })
        .child(div().w_full().min_w_0().child(shown))
        .into_any_element()
}

/// The grip a pane is picked up by (#2683): pressing it and moving lifts the
/// pane, and the drop target under the pointer decides where it lands. The
/// ghost carries the pane's title, so what follows the pointer is the pane the
/// user grabbed and not a blank chip. One grip for both splits: the local
/// header and a paired crab's banner wear this same one (#3416).
pub(crate) fn pane_grip(
    grip: gpui::Stateful<gpui::Div>,
    session: Uuid,
    title: SharedString,
) -> gpui::Stateful<gpui::Div> {
    grip.cursor(CursorStyle::OpenHand).on_drag(
        PaneDrag { session },
        move |_drag, _offset, _window, cx| {
            let title = title.clone();
            cx.new(|_| PaneGhost { title })
        },
    )
}

/// One pane's header: the session's name and the × that closes that pane
/// (#2474). Every pane carries one, so a split reads as two sessions rather
/// than a session beside a nameless strip, and the pane holding the caret
/// wears the accent so Tab's move is visible. The name is the rail's door
/// (#3290): in a split the window footer stands down, so the switcher has to
/// open from the pane itself, and the name is where the session lives.
pub(crate) fn pane_header(
    id: SharedString,
    title: SharedString,
    focused: bool,
    draggable: bool,
    session: Uuid,
    open_sessions: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    close: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let title_color = if focused {
        palette::current().accent
    } else {
        palette::current().text_muted
    };
    // The focused pane wears the accent as a full-width band under its header,
    // so which pane Tab moved to is legible at a glance and not only from the
    // title colour (#2475). A one-pixel rule in the panel colour read as
    // nothing on both themes, which is why the band is two pixels and the
    // unfocused header sits on the same contrast as the divider.
    let rule_color = focus_ring_color(focused);
    let header_bg = if focused {
        palette::current().panel_hi
    } else {
        palette::current().bg
    };
    // The header is the pane's grip (#2683): pressing it and moving picks the
    // whole pane up, and the drop target under the pointer decides where it
    // lands. The ghost carries the pane's title, so what follows the pointer is
    // the pane the user grabbed and not a blank chip.
    let drag_title = title.clone();
    div()
        .flex()
        .flex_row()
        .flex_none()
        .items_center()
        .justify_between()
        .gap_2()
        // Same clearance as the footer: the title and the close glyph have to
        // sit inside the pane's rounded corner, not on its arc.
        .px_3()
        .py_2()
        // The header is the pane's top edge, so its fill has to follow the
        // ring's curve instead of squaring off inside it. gpui clips children
        // to a rectangle (a `ContentMask` carries bounds and no corner radii),
        // so `overflow_hidden` on the pane could never round this fill: the
        // header's own top corners carry the radius the pane draws (#2936).
        .rounded_t(px(CARD_RADIUS))
        .bg(rgb(header_bg))
        .border_b_2()
        .border_color(rgb(rule_color))
        // The grip needs a stateful element: `on_drag` is only offered by
        // `StatefulInteractiveElement`, and a bare `Div` has no id to key the
        // drag on, so the pane's own key rides here (#2683).
        .id(SharedString::from(format!("pane-grip-{id}")))
        .when(draggable, |d| pane_grip(d, session, drag_title))
        .child(
            // The name is a door, the same shape the × is: a stateful child
            // of the grip, so a plain click opens the rail while a
            // press-and-move still lifts the pane by its header (#3290). The
            // arrow is display only; the drag ghost carries the plain name.
            div()
                .id(SharedString::from(format!("pane-title-{id}")))
                .flex_1()
                .min_w_0()
                .truncate()
                .rounded_sm()
                .cursor_pointer()
                .hover(|d| d.bg(rgb(palette::current().panel_hi)))
                .text_xs()
                // The title is the pane's name, so it carries the weight of a
                // heading instead of reading as one more line of body text.
                .font_weight(gpui::FontWeight::BOLD)
                .text_color(rgb(title_color))
                .on_click(open_sessions)
                .child(SharedString::from(format!(
                    "{title} {}",
                    crate::status::DOWN_ARROW
                ))),
        )
        .child(
            div()
                .id(id)
                .px_2()
                .cursor_pointer()
                .text_color(rgb(palette::current().text_muted))
                .hover(|d| d.text_color(rgb(palette::current().accent)))
                .on_click(close)
                .child(SharedString::from("×")),
        )
}

/// The gap either side of the rule between two panes, in px: `gap_2()`.
const SPLIT_GAP_PX: f32 = 8.0;

/// The rule that separates two panes, in px (#2473). Two pixels rather than
/// one, and drawn in the faint text colour rather than a panel tone: at one
/// pixel of `panel_hi` the boundary disappeared into both themes, so a split
/// still read as one transcript with a gap in it.
const SPLIT_DIVIDER_PX: f32 = 2.0;

/// How wide the strip that takes the drag is, in px (#2476). The rule inside
/// it stays [`SPLIT_DIVIDER_PX`]; the strip either side of it is transparent
/// and takes the pointer, because a two pixel target is a pixel hunt.
const SPLIT_HANDLE_PX: f32 = 12.0;

/// How far a pane is drawn back while another one owns the keyboard (#2612).
///
/// It has to read as "disabled" at a glance without hiding the transcript: at
/// 0.62 the body text still parses, and the accent ring on the live pane is
/// unmistakable beside it.
pub(crate) const UNFOCUSED_PANE_OPACITY: f32 = 0.62;

/// The chord that opens a split (#2438, #2471): `ctrl-shift-pipe` puts the
/// panes side by side and `ctrl-shift-underscore` stacks them.
///
/// The window reads it through here rather than inline so the two shapes the
/// platforms send are handled in one place: the base key with shift held, and
/// the shifted glyph on its own, which is all macOS reports once it has folded
/// shift into the character. The rule for which shape means what lives in
/// [`split::chord_layout`].
pub(crate) fn split_chord(ks: &gpui::Keystroke) -> Option<split::Layout> {
    split::chord_layout(
        &ks.key,
        ks.key_char.as_deref(),
        ks.modifiers.control,
        ks.modifiers.shift,
    )
}

/// The chord that rotates the panes (#2580, #2579): `alt+tab` clockwise, then
/// `alt+shift+tab` or `ctrl+shift+tab` anticlockwise (#3519).
///
/// The window reads it through here rather than inline so the rule stays in
/// one place, [`split::rotation_chord`], where `ctrl+alt+tab` and
/// `cmd+alt+tab` are refused and a shifted tab spelled `backtab` is still
/// accepted.
pub(crate) fn rotation_chord(ks: &gpui::Keystroke) -> Option<split::PaneRotation> {
    split::rotation_chord(
        &ks.key,
        ks.modifiers.alt,
        ks.modifiers.control,
        ks.modifiers.platform,
        ks.modifiers.shift,
    )
}

/// The colour of the rule between two panes (#2473). `text_faint` is the
/// quietest colour that still contrasts with `bg` on every theme, where
/// `panel_hi` sat within a few points of the background on the light ones.
pub(crate) fn split_rule_color() -> u32 {
    palette::current().text_faint
}

/// The ring around a pane (#2612): the accent for the leaf that owns the
/// keyboard, the divider colour for the rest.
///
/// Both states carry the same width, so moving the caret never shifts a row.
/// The unfocused ring is not decoration: it is what keeps a dimmed pane
/// readable as a pane instead of as a hole in the window.
pub(crate) fn focus_ring_color(focused: bool) -> u32 {
    if focused {
        palette::current().accent
    } else {
        split_rule_color()
    }
}

/// The band that shows where a dragged pane will land (#2683).
///
/// It covers the half of the pane the pointer is nearest and sits inside the
/// pane's own box, so the drop is aimed before the release instead of guessed
/// after it. The tint is the accent at low alpha with a solid edge, so it reads
/// over a transcript on every theme without hiding the text under it.
pub(crate) fn drop_indicator(half: DropHalf) -> AnyElement {
    let accent = palette::current().accent;
    let band = div()
        .absolute()
        .bg(rgba((accent << 8) | 0x2e))
        .border_2()
        .border_color(rgb(accent));
    let band = if half.layout.is_stacked() {
        let band = band.left(px(0.)).right(px(0.)).h(relative(0.5));
        if half.after {
            band.bottom(px(0.))
        } else {
            band.top(px(0.))
        }
    } else {
        let band = band.top(px(0.)).bottom(px(0.)).w(relative(0.5));
        if half.after {
            band.right(px(0.))
        } else {
            band.left(px(0.))
        }
    };
    band.into_any_element()
}

/// What one pane may plan its rows against (#2473, #2476). Side by side the
/// halves share the content width less the gap either side of the handle and
/// the handle itself, and `share` is the chat's part of that. Stacked, each
/// pane spans the full width and only the height is divided, so a row there is
/// planned against all of it.
pub(crate) fn split_pane_width(content: f32, stacked: bool, share: f32) -> f32 {
    if stacked {
        content
    } else {
        (content - SPLIT_GAP_PX * 2.0 - SPLIT_HANDLE_PX) * share
    }
}

/// The share of its pane the single-pane conversation draws at (#2586, #3532).
/// A proportion is responsive at any resolution: the column scales with the
/// pane instead of staying a fixed pixel strip that looks thin on a wide,
/// high-resolution window. The transcript stays centred inside it.
pub(crate) const CHAT_MEASURE_FRACTION: f32 = 0.8;

/// The widest the proportional measure may grow before the wide-pane floor
/// takes over, in px (#3532). Without a ceiling a very wide pane draws an
/// almost full-width wall of text, which is hard to read: the eye travels too
/// far back to the left margin. The measure scales with the pane up to this
/// readable maximum and then holds, until half the pane overtakes it (#3552).
pub(crate) const CHAT_MEASURE_MAX_PX: f32 = 1200.0;

/// The share of its pane a wide single pane draws at (#3552). The capped
/// measure stops growing while the window keeps growing, so on a very wide
/// window the column reads as a thin strip, about a third of the UI. Past the
/// point where half the pane overtakes the capped measure, the column grows
/// at half the pane: about half the window once the rail is accounted for.
pub(crate) const CHAT_MEASURE_WIDE_FRACTION: f32 = 0.5;

/// The narrowest the reader can drag the single-pane column, in px: the fixed
/// strip the measure was from #2586 until #3532 made it proportional. The
/// default measure stays what it is; only a drag takes the column down this
/// far, and never past it. A pane too narrow for the two to differ gets the
/// measure alone, so the floor can never pass the ceiling.
pub(crate) const CHAT_MEASURE_MIN_PX: f32 = 760.0;

/// What the conversation draws at, given the pane it sits in, whether the
/// window is split, and the width the reader dragged it to (#2586). A split
/// window is exempt: every pane there takes its full span, however narrow,
/// because a half-width pane is already the measure. A single pane takes a
/// proportion of its own width, capped at a readable maximum so it is
/// responsive without becoming a wall (#3532), and never less than half the
/// pane, so a wide window reads half chat rather than a thin strip (#3552).
/// A dragged width stands in for that default inside the band
/// `chat_measure_range` allows: one kept from a wider window clamps down to
/// the ceiling, and one too narrow clamps up to the floor.
pub(crate) fn chat_measure(pane_width: f32, split: bool, chosen: Option<f32>) -> f32 {
    if split {
        return pane_width;
    }
    let (floor, ceiling) = chat_measure_range(pane_width);
    chosen.map_or(ceiling, |width| width.clamp(floor, ceiling))
}

/// The band a single pane's column may be dragged through, as `(floor,
/// ceiling)` in px. The ceiling is the measure the pane draws at on its own
/// and the floor is `CHAT_MEASURE_MIN_PX`, or the ceiling itself on a pane
/// too narrow for the two to differ.
pub(crate) fn chat_measure_range(pane_width: f32) -> (f32, f32) {
    let ceiling = (pane_width * CHAT_MEASURE_FRACTION)
        .min(CHAT_MEASURE_MAX_PX)
        .max(pane_width * CHAT_MEASURE_WIDE_FRACTION);
    (CHAT_MEASURE_MIN_PX.min(ceiling), ceiling)
}

/// The column's width after the pointer travelled `outward` px away from the
/// column's centre, from a width of `from`. The column stays centred, so a
/// change in width moves each edge by half of it: doubling the travel keeps
/// the grabbed edge under the pointer and mirrors it on the other side, the
/// one way a centred column resizes without drifting off centre. The result
/// stays in the pane's band.
pub(crate) fn chat_width_dragged(from: f32, outward: f32, pane_width: f32) -> f32 {
    let (floor, ceiling) = chat_measure_range(pane_width);
    let next = from + 2.0 * outward;
    // A pointer position that is not a number leaves the width where it was:
    // a NaN would reach the layout file, which cannot hold one.
    if next.is_finite() {
        next.clamp(floor, ceiling)
    } else {
        from
    }
}

/// How wide each of the two grab strips on the single-pane column's edges is,
/// in px: the rail splitter's own width. A narrower strip cannot track a
/// pointer that is moving fast when it lands.
pub(crate) const CHAT_MEASURE_HANDLE_PX: f32 = 4.0;

/// Where the single-pane column's two grab strips sit, as the x offset of
/// each strip's left edge from the left edge of the box the column is centred
/// in: `container` is that box's width and `measure` the column's, while
/// `pane_width` is the width the measure was read from and so fixes the band.
/// `None` when there is nothing to grab: a column as wide as its box, so the
/// strips would sit outside it, or a pane whose band has collapsed, so a drag
/// could not move the width.
pub(crate) fn chat_edge_offsets(
    pane_width: f32,
    container: f32,
    measure: f32,
) -> Option<(f32, f32)> {
    let (floor, ceiling) = chat_measure_range(pane_width);
    if measure >= container || floor >= ceiling {
        return None;
    }
    let half = CHAT_MEASURE_HANDLE_PX / 2.0;
    let gutter = (container - measure) / 2.0;
    Some((gutter - half, gutter + measure - half))
}

/// One grab strip for the single-pane column: the column's full height and
/// `CHAT_MEASURE_HANDLE_PX` wide, with the rail splitter's hairline down its
/// middle and its resize cursor. It is absolute, so the column it rides has
/// to be the box it is positioned against. Unlike the rail's, it carries no
/// id: the two would clash as siblings, and nothing here needs one.
pub(crate) fn chat_edge_strip(
    offset: f32,
    grab: impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    div()
        .absolute()
        .left(px(offset))
        .top_0()
        .bottom_0()
        .w(px(CHAT_MEASURE_HANDLE_PX))
        .flex()
        .justify_center()
        .cursor_col_resize()
        .child(
            div()
                .w(px(1.0))
                .h_full()
                .bg(crate::topic_tabs::separator_color())
                .hover(|d| d.bg(rgb(palette::current().accent))),
        )
        .on_mouse_down(MouseButton::Left, grab)
}

/// The least height the conversation keeps, whatever the rows under it ask
/// for (#2985).
///
/// The transcript asks for this floor itself, and a bare child of the window's
/// column honours it. The centred column that wraps it did not: it declared
/// `min_h_0()`, which throws the floor away, so when the plan card, the queue
/// strip, the suggested options and a tall draft together outgrew the window,
/// taffy handed this wrapper zero height and the transcript was clipped out
/// entirely. The region then painted as the window background: a chat that
/// goes completely black, no panic, no failed request, nothing in the log.
pub(crate) const CONVERSATION_FLOOR: f32 = transcript::TRANSCRIPT_MIN_H;

/// One line when the conversation collapses under its floor, and one when it
/// comes back (#2985).
///
/// This window had no witness for that state at all: a black chat raised
/// nothing, so a report arrived with nothing to read beside it. The listener
/// runs on every frame the conversation paints, so it writes only when the
/// height crosses the floor, not per frame.
pub(crate) fn witness_conversation_height(height: Option<f32>) {
    static LAST: AtomicU32 = AtomicU32::new(u32::MAX);
    let Some(height) = height.filter(|height| height.is_finite()) else {
        return;
    };
    let height = height.round();
    let previous = LAST.swap(height.to_bits(), Ordering::Relaxed);
    let previous = if previous == u32::MAX {
        None
    } else {
        Some(f32::from_bits(previous))
    };
    let collapsed = height < CONVERSATION_FLOOR;
    match previous {
        None if collapsed => logging::info(&format!(
            "conversation height {height:.0}px: under the {CONVERSATION_FLOOR:.0}px floor, \
             the chat paints as the window background"
        )),
        Some(was) if was < CONVERSATION_FLOOR && !collapsed => logging::info(&format!(
            "conversation height {height:.0}px: back above the {CONVERSATION_FLOOR:.0}px floor"
        )),
        _ => {}
    }
}

/// The same centred column for the chat's chrome (#2588): the plan card, the
/// composer and the footer take the conversation's measure instead of the
/// pane's whole width, so the lower half of the window reads on one axis with
/// the text above it. It carries no vertical flex, because these rows keep the
/// height they ask for rather than growing into the column's slack.
pub(crate) fn chat_measure_row(view: AnyElement, width: f32) -> AnyElement {
    div()
        .flex()
        .flex_row()
        .flex_none()
        .w_full()
        .min_w_0()
        .justify_center()
        .child(
            div()
                .flex()
                .flex_col()
                .flex_none()
                .w(px(width))
                .min_w_0()
                .child(view),
        )
        .into_any_element()
}

/// The chat's chrome takes the conversation's measure (#2588, #2590), so the
/// plan card, the strips, the popups, the composer and the footer all sit on
/// the axis the text above them draws on. It is a no-op wherever the transcript
/// itself is not centred, which covers every split pane.
pub(crate) fn central(view: AnyElement, centred: bool, measure: f32) -> AnyElement {
    if centred {
        chat_measure_row(view, measure)
    } else {
        view
    }
}

/// The rule between two panes: vertical when they sit side by side, horizontal
/// when they stack, and draggable to resize both (#2473, #2476). The strip is
/// the target and the rule inside it is what is drawn, so the layout is
/// unchanged but the pointer has a real target to grab.
pub(crate) fn split_divider(
    stacked: bool,
    grab: impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    div()
        .id("split-divider")
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .when(stacked, |d| d.h(px(SPLIT_HANDLE_PX)).w_full())
        .when(!stacked, |d| d.w(px(SPLIT_HANDLE_PX)).h_full())
        .cursor(if stacked {
            CursorStyle::ResizeUpDown
        } else {
            CursorStyle::ResizeLeftRight
        })
        .on_mouse_down(MouseButton::Left, grab)
        .child(
            div()
                .when(stacked, |d| d.h(px(SPLIT_DIVIDER_PX)).w_full())
                .when(!stacked, |d| d.w(px(SPLIT_DIVIDER_PX)).h_full())
                .bg(rgb(split_rule_color())),
        )
}

#[cfg(test)]
mod window_footer_tests {
    use super::window_footer_yields;

    /// The window keeps its footer while it is one pane: the row is the only
    /// place the pair, the path and the branch are named.
    #[test]
    fn one_pane_keeps_the_window_footer() {
        assert!(!window_footer_yields(1));
    }

    /// Two panes or more hand the row to the panes: each one already names its
    /// own pair, so the window row would only print a second, staler model.
    #[test]
    fn a_split_yields_the_window_footer() {
        assert!(window_footer_yields(2));
        assert!(window_footer_yields(4));
    }
}
