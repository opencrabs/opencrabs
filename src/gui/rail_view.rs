//! The session rail as an entity of its own (#2933).
//!
//! The rail used to be built inline in `Dashboard::render`: every row, every
//! topic chip, every badge and the filter menu were minted on the window's
//! frame, and every chip re-measured its label against the text system. A
//! transcript streaming at 5 Hz paid all of that per frame whether or not
//! anything in the rail had moved.
//!
//! It is a view now, inserted through gpui's cached path (`AnyView::cached`,
//! `gpui-0.2.2/src/view.rs:103`) the way a split pane is (#2805). The window
//! hands it a frame of plain data and stops there: an identical frame notifies
//! nothing, so a repaint the rail has no stake in replays its last prepaint
//! instead of rebuilding it. The shared animation clock drives the rail
//! spinner and live-card timer in phase, while each surface repaints alone.
//!
//! Two rules come with the cached path, both learned on the panes:
//!
//! - the view is laid out as a ROOT (`element.layout_as_root(bounds.size)`),
//!   where `flex_1` sizes nothing, so its root fills the box with `size_full`
//!   and the box itself is spelled out in [`rail_root_style`];
//! - a cached view replays until its entity is notified, so everything the
//!   paint reads has to reach it through the frame. Nothing here reaches back
//!   into the window's state while the window may be drawing it.

use std::sync::Arc;
use std::time::Duration;

use gpui::{
    AnyElement, App, ClickEvent, Context, Div, Image, IntoElement, MouseButton, MouseDownEvent,
    Render, SharedString, Stateful, StyleRefinement, WeakEntity, Window, div, prelude::*, px, rems,
    rgb,
};

use crate::palette;
use crate::rail_activity;
use crate::sessions;
use crate::topic_icons;

/// The rail, drawn from the frame the window resolved for it.
pub(crate) struct RailView {
    /// The window this rail belongs to. A rail listener never acts on its own:
    /// it asks the window, which is where the session state, the split pick and
    /// the menus live.
    dashboard: Link,
    /// The scroll container's handle, shared with the window so the keyboard
    /// walk keeps scrolling the rail it already owns.
    scroll: gpui::ScrollHandle,
    /// Poll ticks since the rail opened, so the spinner advances on the
    /// repaint cadence rather than on the poll's.
    tick: u64,
    /// The motion the last paint drew (#2842). A tick that would draw the same
    /// it already drew asks for nothing, which is how an idle rail sleeps even
    /// while it holds a badge.
    painted: rail_activity::Motion,
    frame: RailFrame,
}

/// Everything the rail paints, resolved by the window (#2933).
///
/// Plain data, and deliberately `PartialEq`: the frame is what decides whether
/// the rail is notified, so two frames that would paint the same pixels have to
/// compare equal. That is why no element, no `Session` and no clock phase
/// crosses this boundary.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct RailFrame {
    /// The column's width, in rems, and the window's root size.
    pub(crate) width_rem: f32,
    pub(crate) rem: f32,
    /// The find field, the ledger error and the hit count.
    pub(crate) head: sessions::RailHead,
    pub(crate) rows: Vec<RailRow>,
    /// The channel chip at the end of the column (#2452), when a configured
    /// channel has no live owner.
    pub(crate) footer: Option<RailFooter>,
    /// The filter menu's state (#2719, #2787).
    pub(crate) filter: sessions::RailFilter,
    pub(crate) filter_open: bool,
    /// The crabs under the logo (#3250). `None` is `[gui] instance_rail` off,
    /// and then the brand row is main's: the bare logo, no arrow, no list.
    pub(crate) crabs: Option<crate::instance_strip::StripFrame>,
    /// The crabs as collapsible session cards (#3411). `Some` whenever
    /// `[gui] instance_rail` is on: this machine's card first, then one card
    /// per paired crab in the store's order. `rows` holds the visible cards
    /// flattened across the unfolded groups, so a folded group's sessions
    /// are not built, walked or painted. `None` keeps the flat, pre-groups
    /// rail for a window with the feature off.
    pub(crate) groups: Option<Vec<CrabGroupFrame>>,
    /// Whether the five nav cards are folded down to just "+ New" (#3338).
    /// In the frame, not read from the window, because the rail is cached: a
    /// fold the frame does not carry would never repaint.
    pub(crate) nav_collapsed: bool,
    /// Whether the Files card has a conversation to open (#3338). No chat open
    /// means the card is dim and inert, not a door into an empty screen.
    pub(crate) files_enabled: bool,
}

/// One card in the rail.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct RailRow {
    pub(crate) card: sessions::RailCard,
    /// Which crab's session this row names (#3411): `None` is this machine's
    /// own, `Some(host_id)` is a paired crab's. The pick and the menu route
    /// on it, because a grouped rail can show both kinds at once and a remote
    /// id handed to a local writer would be a session this window never saw.
    pub(crate) host: Option<String>,
    /// Whether the pin draws filled (#2803).
    pub(crate) favorite: bool,
    pub(crate) flags: RailRowFlags,
    /// The topic chips this card carries, when it is a parent.
    pub(crate) chips: Option<RailChips>,
}

/// One crab's collapsible card in the grouped rail (#3411).
///
/// The header paints the chevron, the crab's square, its name and how many
/// sessions it holds; the rows it folds out are `rows[row_start..row_start +
/// row_len]` in the frame's flat list. Plain data like everything the rail
/// paints: an identical group compares equal and the cached rail sleeps.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct CrabGroupFrame {
    /// `None` is this machine's crab, `Some(host_id)` a paired one.
    pub(crate) host_id: Option<String>,
    /// The paired crab's square data. `None` for this machine, whose square
    /// is the logo.
    pub(crate) badge: Option<crate::instance_strip::StripBadge>,
    /// What the header names: "this crab" or the owner's name for the crab.
    pub(crate) label: SharedString,
    /// Whether this is the crab the window is talking to. The accent belongs
    /// to that card alone, the strip's one rule (#3250).
    pub(crate) held: bool,
    /// Folded cards paint the header alone. Remotes start folded (#3411).
    pub(crate) folded: bool,
    /// How many sessions the card holds, when the crab has answered. `None`
    /// is "not asked yet", which paints no number rather than an invented one.
    pub(crate) count: Option<usize>,
    /// What an unfolded card with no rows says: the list is in flight, the
    /// crab refused, or it answered with no sessions.
    pub(crate) notice: Option<SharedString>,
    /// Where this group's rows start in the frame's flat `rows`, and how many
    /// follow. Zero-length while folded or while the crab has nothing to show.
    pub(crate) row_start: usize,
    pub(crate) row_len: usize,
}

/// The data half of [`sessions::RowFlags`]: what the card prints, with the two
/// elements it also needs (the pin control and the icon) left to the rail,
/// which is the only place a listener can be minted.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct RailRowFlags {
    pub(crate) selected: bool,
    pub(crate) cursored: bool,
    pub(crate) indented: bool,
    pub(crate) closed: bool,
    /// Whether this row has work in flight and whether its plan waits (#2636).
    /// The glyph itself is the rail's, because it moves with the rail's clock.
    pub(crate) mark: rail_activity::RowState,
    pub(crate) preview: Option<SharedString>,
    pub(crate) activity: Option<SharedString>,
    pub(crate) plan: Option<(usize, usize)>,
    pub(crate) flash: bool,
    pub(crate) running: Option<SharedString>,
    pub(crate) cost: f64,
    pub(crate) stamp_at: chrono::DateTime<chrono::Utc>,
    pub(crate) icon: Option<RailIcon>,
}

/// The stored icon of a card, resolved to the shape the paint needs (#2790).
///
/// The window owns the decoded-image cache, so it decides which of the three
/// resolvers applies and the rail only draws the answer.
#[derive(Clone, Debug)]
pub(crate) enum RailIcon {
    /// An embedded mark or a crab icon, by its stored value.
    Mark(String),
    /// A custom image the window already decoded.
    Picture(Arc<Image>),
    /// A legacy glyph, drawn as text.
    Glyph(String),
}

impl PartialEq for RailIcon {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Mark(a), Self::Mark(b)) | (Self::Glyph(a), Self::Glyph(b)) => a == b,
            // One handle per stored value (#2790), so two rows sharing a picture
            // share the pointer. A re-decode after a pick is a different
            // picture and has to repaint.
            (Self::Picture(a), Self::Picture(b)) => Arc::ptr_eq(a, b),
            _ => false,
        }
    }
}

/// A parent card's topic strip (#2701).
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct RailChips {
    /// Whether the "+N" pill has been opened.
    pub(crate) expanded: bool,
    /// Every topic under the card, in the order the strip paints them.
    pub(crate) kids: Vec<RailTopic>,
}

/// One topic chip: a child conversation painted as a pill on its parent.
///
/// The paint-side twin of `sessions::RailChip`, which carries the ledger facts
/// the strip is ordered by. This one carries only what the pill draws, and no
/// clock: the spinner comes from the rail's own.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct RailTopic {
    pub(crate) id: uuid::Uuid,
    pub(crate) title: SharedString,
    pub(crate) mark: rail_activity::RowState,
    pub(crate) selected: bool,
    pub(crate) plan: Option<(usize, usize)>,
}

/// Whether a chip says work is still going in that topic (#3020, #3106).
///
/// A running turn is a badge and a plan waiting for approval is a ring, so both
/// keep the chip visible when the strip folds. A plan progress bar is neither:
/// it is state, not work in flight, and it has no freshness gate, so counting
/// it here pinned every topic with an abandoned plan file into the folded strip
/// for as long as that file lived. A plan that is actually running already sets
/// the badge, so nothing live is lost by dropping the bar.
pub(crate) fn chip_in_flight(kid: &RailTopic) -> bool {
    kid.mark.badge.is_some() || kid.mark.ring
}

/// Which chips a folded strip paints (#3020).
///
/// A folded strip shows three chips, but position is not the rule: a chip with
/// work in flight is the one the reader needs, so it keeps its place wherever
/// it sits in the ledger order. The other slots go to the leading chips that
/// are not already in, so a busy chip at position four keeps the three idle
/// chips in front of it instead of replacing one, and the painted order stays
/// the ledger's. A busy chip never jumps when a neighbour folds.
pub(crate) fn folded_mask(kids: &[RailTopic]) -> Vec<bool> {
    /// The three chips a folded strip always shows.
    const BUDGET: usize = 3;
    let mut shown = vec![false; kids.len()];
    let mut kept = 0;
    // 1. Every chip with work in flight is in, wherever it sits.
    for (i, kid) in kids.iter().enumerate() {
        if chip_in_flight(kid) {
            shown[i] = true;
            kept += 1;
        }
    }
    // 2. The leading chips that are not in yet fill the rest of the budget,
    // in ledger order, so the strip still reads from the top of the list.
    for slot in shown.iter_mut() {
        if kept >= BUDGET {
            break;
        }
        if !*slot {
            *slot = true;
            kept += 1;
        }
    }
    shown
}

/// The channel chip at the end of the rail (#2452).
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct RailFooter {
    pub(crate) line: SharedString,
    pub(crate) error: Option<SharedString>,
    /// "Start daemon", or "starting..." while the installer runs.
    pub(crate) action: SharedString,
}

/// The window handle a rail listener needs.
///
/// Cloned into every closure. A listener runs with `&mut Context<RailView>`,
/// which is no place to act on the window's session state, so it asks the
/// window to do it: one upgrade, one call, and a rail that outlives the window
/// simply stops asking.
#[derive(Clone)]
struct Link(WeakEntity<crate::Dashboard>);

impl Link {
    /// Run `f` on the window, if it is still open.
    fn act<R>(
        &self,
        cx: &mut App,
        f: impl FnOnce(&mut crate::Dashboard, &mut Context<crate::Dashboard>) -> R,
    ) {
        if let Some(dashboard) = self.0.upgrade() {
            let _ = dashboard.update(cx, f);
        }
    }
}

/// One icon button in the rail header (#2969).
///
/// The padding is the hit box: an icon alone is a 16px target, and the header
/// row is the one place in the rail where a miss costs a whole repaint of the
/// list underneath it.
pub(crate) fn header_button(id: &'static str, glyph: impl IntoElement) -> Stateful<Div> {
    // The buttons live on the window's drag handle (#3014), so a press on one
    // stays a press on the button instead of starting a window move.
    crate::window_controls::inside_drag_handle(div().id(id))
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .p_1()
        .rounded_sm()
        .cursor_pointer()
        .hover(|d| d.bg(rgb(palette::current().panel_hi)))
        .child(glyph)
}

impl RailView {
    pub(crate) fn new(dashboard: WeakEntity<crate::Dashboard>, scroll: gpui::ScrollHandle) -> Self {
        Self {
            dashboard: Link(dashboard),
            scroll,
            tick: 0,
            painted: rail_activity::Motion::STILL,
            frame: RailFrame::default(),
        }
    }

    /// Hand the rail the frame the window resolved for it (#2933).
    ///
    /// A frame that compares equal notifies nothing, and a view that was not
    /// notified replays its last prepaint. That comparison is the whole saving,
    /// which is why it is derived over the frame rather than a stamp the window
    /// has to keep in step with every field the paint reads.
    pub(crate) fn set_frame(&mut self, frame: RailFrame, cx: &mut Context<Self>) {
        if self.frame == frame {
            return;
        }
        self.frame = frame;
        cx.notify();
    }

    /// Advance the rail's animation (#2933).
    ///
    /// Called from the window's poll, which already runs at 20 Hz. Only a frame
    /// that actually moves asks for the next paint, and it asks the rail alone:
    /// the window is not notified, so the transcripts beside the rail are
    /// replayed rather than rebuilt for a glyph.
    ///
    /// The paint is owed when the motion would differ from the one already on
    /// screen, never merely because a tick came round (#2842). A badge that
    /// holds still, which is what a plan task in flight draws, asks for nothing
    /// and the idle window stops repainting altogether. The cadence gate stays
    /// so a comparison can never turn the 20 Hz poll into a 20 Hz paint.
    pub(crate) fn tick(&mut self, cx: &mut Context<Self>) {
        self.tick = self.tick.wrapping_add(1);
        if !crate::busy_repaint_due(self.tick) {
            return;
        }
        let motion = self.frame.motion(rail_activity::animation_phase());
        if motion == self.painted {
            return;
        }
        self.painted = motion;
        cx.notify();
    }
}

impl RailFrame {
    /// What the rail's own clock draws right now (#2842).
    ///
    /// The spinner glyph and the waiting-plan ring are the rail's animations:
    /// the plan bar's settle flash is not, because the window resolves its lit
    /// half from its own clock and the frame carries the answer.
    ///
    /// Every animating surface reads the same phase, so one glyph and one ring
    /// alpha describe the whole column however many rows carry them. The
    /// decision lives in `rail_activity::motion` so it can be tested without a
    /// window; this only gathers the marks it reads.
    pub(crate) fn motion(&self, phase: Duration) -> rail_activity::Motion {
        rail_activity::motion(
            self.rows.iter().flat_map(|row| {
                std::iter::once(row.flags.mark).chain(
                    row.chips
                        .iter()
                        .flat_map(|chips| chips.kids.iter().map(|kid| kid.mark)),
                )
            }),
            phase,
        )
    }
}

/// The rail's root, the box the cached view lays out as a ROOT.
///
/// `size_full` and not `flex_1`: on the cached path the view is laid out
/// against the box the parent reserved, and a flex share sizes nothing there.
/// The pane learned this the visible way (#2805), with a leaf drawn taller than
/// its box over the strips beside it.
pub(crate) fn rail_root() -> Div {
    div().flex().flex_col().size_full().min_w_0().min_h_0()
}

/// The box the window reserves for the rail (#2933), handed to the cached view
/// path so the reserved box and the drawn one cannot drift (#2805).
///
/// The width is the window's, because the rail is a fixed column beside its
/// splitter rather than a share of the row.
pub(crate) fn rail_root_style(width_rem: f32) -> StyleRefinement {
    let mut boxed = div()
        .flex_none()
        .w(rems(width_rem))
        .h_full()
        .min_w_0()
        .min_h_0();
    boxed.style().clone()
}

/// How far a crab's nested body hangs from the rail's edge (#3424): one step
/// in from the header's own inset, so the guide reads as hanging from the
/// header above it.
const RAIL_NEST_INSET_PX: f32 = 14.0;

/// The body a crab's group paints its rows inside (#3424): the indent and the
/// quiet vertical guide that make a card's sessions read as children of the
/// header above them instead of rows that escaped it. The guide is the same
/// quiet border the pairing form's shell draws.
fn nested_shell(child: AnyElement) -> AnyElement {
    div()
        .flex()
        .flex_col()
        .ml(px(RAIL_NEST_INSET_PX))
        .border_l_1()
        .border_color(rgb(palette::current().panel_hi))
        .child(child)
        .into_any_element()
}

impl Render for RailView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // One phase for the whole column, read once: every spinner in the rail
        // blinks on the same frame instead of one behind its neighbour.
        let phase = rail_activity::animation_phase();
        let mut rows: Vec<AnyElement> = Vec::with_capacity(self.frame.rows.len());
        if let Some(groups) = &self.frame.groups {
            // The grouped rail (#3411): each crab's header, then the rows its
            // fold leaves visible, then the one line an empty unfolded card
            // owes the reader. The rows are the flat rail's cards painted
            // nested (#3424): same facts, compact size, hung from the header
            // by the guide their shell draws.
            for group in groups {
                rows.push(self.crab_group_header(group, cx));
                for row in &self.frame.rows[group.row_start..group.row_start + group.row_len] {
                    rows.push(nested_shell(self.row_element(row, phase, true, window, cx)));
                }
                if !group.folded
                    && group.row_len == 0
                    && let Some(notice) = &group.notice
                {
                    // The notice hangs inside the same shell, so an empty or
                    // loading card still reads as the crab's own body (#3424).
                    rows.push(nested_shell(
                        div()
                            .w_full()
                            .px_3()
                            .py_1()
                            .text_size(rems(0.6875))
                            .text_color(rgb(palette::current().text_muted))
                            .child(notice.clone())
                            .into_any_element(),
                    ));
                }
            }
        } else {
            for row in &self.frame.rows {
                rows.push(self.row_element(row, phase, false, window, cx));
            }
        }
        // The channel chip (#2452): quiet notice plus the one action, drawn at
        // the end of the rail only while a configured channel has no live owner.
        let footer = self
            .frame
            .footer
            .as_ref()
            .map(|footer| self.footer_chip(footer, cx));
        let brand = sessions::RailBrand {
            actions: Some(self.header_buttons(cx)),
            crabs: self
                .frame
                .crabs
                .as_ref()
                .map(|crabs| self.crab_brand(crabs, cx)),
        };
        // The chrome above the cards (#3338): the five doors, the Recents
        // heading's funnel, and the chips the funnel opens.
        let chrome = sessions::RailChrome {
            nav: self.nav_rows(cx),
            nav_collapsed: self.frame.nav_collapsed,
            funnel: Some(self.funnel_button(cx)),
            filter_control: self.filter_control(cx),
        };
        rail_root().child(sessions::rail(
            &self.frame.head,
            rows,
            self.frame.width_rem,
            &self.scroll,
            footer,
            brand,
            chrome,
        ))
    }
}

impl RailView {
    /// One card: its pin, its stored icon, its chips, and the three handlers
    /// that reach the window.
    fn row_element(
        &self,
        row: &RailRow,
        phase: Duration,
        nested: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = row.card.id;
        let link = self.dashboard.clone();
        // Right-click asks for the row's menu: pin and delete without the slide
        // gesture or a chord (#2354). The card takes the pointer, not the
        // keyboard, so the composer keeps its caret while it is open (#2798).
        let ask_menu = {
            let link = link.clone();
            let menu_host = row.host.clone();
            cx.listener(move |_rail, ev: &MouseDownEvent, _window, cx| {
                let at = ev.position;
                let menu_host = menu_host.clone();
                link.act(cx, move |dash, cx| {
                    dash.rail_row_menu(id, menu_host, at, cx)
                });
            })
        };
        // The visible pin and the context menu share one favorite writer
        // (#2803). Stopping the press keeps the row closed and prevents a slide.
        let toggle_pin = {
            let link = link.clone();
            cx.listener(move |_rail, _ev: &MouseDownEvent, _window, cx| {
                cx.stop_propagation();
                link.act(cx, move |dash, cx| dash.rail_toggle_pin(id, cx));
            })
        };
        let pin_toggle =
            sessions::pin_toggle(id, row.favorite).on_mouse_down(MouseButton::Left, toggle_pin);
        // One media size per row (#3424): a nested row's stored icon hangs a
        // half rem smaller, the size row() gives its own marks.
        let mark_rems = if nested {
            sessions::RAIL_NEST_MARK_REMS
        } else {
            sessions::RAIL_MARK_REMS
        };
        let flags = sessions::RowFlags {
            selected: row.flags.selected,
            cursored: row.flags.cursored,
            pin_toggle: Some(pin_toggle),
            indented: row.flags.indented,
            nested,
            closed: row.flags.closed,
            // One glyph cell, from the rail's own clock, so a list of busy rows
            // blinks as one spinner instead of ten (#2636). Only a live turn
            // spins; a plan badge holds still (#2842).
            badge: row
                .flags
                .mark
                .badge
                .map(|badge| rail_activity::glyph(badge, phase)),
            preview: row.flags.preview.clone(),
            activity: row.flags.activity.clone(),
            plan: row.flags.plan,
            flash: row.flags.flash,
            running: row.flags.running.clone(),
            cost: row.flags.cost,
            stamp_at: row.flags.stamp_at,
            // The stored icon leads the row (#2790), resolved by the window
            // because it owns the decoded-image cache. The paint never reads a
            // file.
            icon: row.flags.icon.as_ref().and_then(|icon| match icon {
                RailIcon::Mark(stored) => topic_icons::tab_icon(stored, mark_rems),
                RailIcon::Picture(image) => {
                    Some(topic_icons::cached_picture(image.clone(), mark_rems))
                }
                RailIcon::Glyph(stored) => Some(topic_icons::tab_glyph(stored, mark_rems)),
            }),
        };
        let chips = row
            .chips
            .as_ref()
            .map(|chips| self.chip_strip(row, chips, phase, window, cx));
        // No menu is passed in: the card is built once at the window root,
        // because a child of the row would inherit the row's frame and the card
        // is placed in window coordinates (#2742).
        let r = sessions::row(&row.card, flags, chips);
        // The press starts the slide that opens the card's menu.
        let press = {
            let link = link.clone();
            cx.listener(move |_rail, _ev: &MouseDownEvent, window, cx| {
                let from = f32::from(window.mouse_position().x);
                link.act(cx, move |dash, cx| dash.rail_row_press(id, from, cx));
            })
        };
        let pick = {
            let link = link.clone();
            let row_host = row.host.clone();
            cx.listener(move |_rail, _ev: &ClickEvent, _window, cx| {
                let row_host = row_host.clone();
                link.act(cx, move |dash, cx| dash.rail_row_pick(id, row_host, cx));
            })
        };
        let r = r.on_mouse_down(MouseButton::Right, ask_menu);
        let r = r.on_mouse_down(MouseButton::Left, press);
        // A plan waiting for approval rings its row until it is opened. The
        // border lives on this wrapper, never inside `sessions::row`: the row
        // stays the square, edge-to-edge tile #2540 pins, and the ring is a
        // frame around it rather than a card. Wrapped after the click is
        // attached, so the row keeps the handlers it was built with and only
        // gains a frame.
        rail_activity::ring(sessions::on_click(r, pick), row.flags.mark.ring, phase)
            .into_any_element()
    }

    /// A parent card's topic chips (#2701): three by default, a "+N" pill
    /// expands the rest, a collapse pill folds them back. Each chip opens its
    /// child and offers the shared context menu on right-click, with its own
    /// live glyph.
    fn chip_strip(
        &self,
        row: &RailRow,
        chips: &RailChips,
        phase: Duration,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let id = row.card.id;
        // Which chips the strip paints (#3020). Expanded shows every topic; a
        // folded strip keeps every chip with work in flight and fills the rest
        // of the three-chip budget with idle ones, in ledger order.
        let shown = if chips.expanded {
            vec![true; chips.kids.len()]
        } else {
            folded_mask(&chips.kids)
        };
        // Each chip is measured as it is built: the strip places the chips
        // itself so the first row can stop short of the pin while the rows
        // below keep the full card width (#2809).
        let mut els: Vec<(Stateful<Div>, f32)> = Vec::new();
        for (kid, shown) in chips.kids.iter().zip(shown.iter()) {
            if !*shown {
                continue;
            }
            let kid_id = kid.id;
            let title = &kid.title;
            let live = kid
                .mark
                .badge
                .map(|badge| rail_activity::glyph(badge, phase));
            let link = self.dashboard.clone();
            // The chip belongs to its card's crab (#3516): the pick and the
            // menu route on the row's host, never on the crab the window holds.
            let open = {
                let link = link.clone();
                let host = row.host.clone();
                cx.listener(move |_rail, _ev: &ClickEvent, _window, cx| {
                    cx.stop_propagation();
                    let host = host.clone();
                    link.act(cx, move |dash, cx| dash.rail_chip_pick(kid_id, host, cx));
                })
            };
            let ask = {
                let link = link.clone();
                let host = row.host.clone();
                cx.listener(move |_rail, ev: &MouseDownEvent, _window, cx| {
                    cx.stop_propagation();
                    let at = ev.position;
                    let host = host.clone();
                    link.act(cx, move |dash, cx| {
                        dash.rail_chip_menu(kid_id, host, at, cx)
                    });
                })
            };
            let chip =
                sessions::topic_chip(kid_id, title, live, kid.mark.ring, kid.selected, kid.plan)
                    .on_click(open)
                    .on_mouse_down(MouseButton::Right, ask);
            let width =
                sessions::chip_width(window, title, live.is_some() || kid.mark.ring, kid.selected);
            els.push((chip, width));
        }
        let hidden = shown.iter().filter(|shown| !**shown).count();
        if hidden > 0 {
            let label = SharedString::from(format!("+{hidden}"));
            let width = sessions::count_chip_width(window, &label);
            let expand = {
                let link = self.dashboard.clone();
                cx.listener(move |_rail, _ev: &ClickEvent, _window, cx| {
                    cx.stop_propagation();
                    link.act(cx, move |dash, cx| dash.rail_expand_chips(id, cx));
                })
            };
            els.push((sessions::count_chip(id, label).on_click(expand), width));
        } else if chips.expanded && chips.kids.len() > 3 {
            let label = SharedString::from("\u{2212}");
            let width = sessions::count_chip_width(window, &label);
            let collapse = {
                let link = self.dashboard.clone();
                cx.listener(move |_rail, _ev: &ClickEvent, _window, cx| {
                    cx.stop_propagation();
                    link.act(cx, move |dash, cx| dash.rail_collapse_chips(id, cx));
                })
            };
            els.push((sessions::count_chip(id, label).on_click(collapse), width));
        }
        // The pin floats at the strip's right edge, so the first row hands it
        // the space and every row below runs edge to edge (#2809). The strip is
        // packed here, where the widths and the card's own width are both known.
        let widths: Vec<f32> = els.iter().map(|(_, width)| *width).collect();
        let rem = self.frame.rem;
        let (first, rest) = sessions::strip_budgets(rem, self.frame.width_rem * rem);
        let counts = sessions::pack_rows(&widths, rem * 0.25, first, rest);
        let mut chips = els.into_iter().map(|(chip, _)| chip);
        let rows: Vec<Vec<Stateful<Div>>> = counts
            .into_iter()
            .map(|count| chips.by_ref().take(count).collect())
            .collect();
        sessions::topic_chips(id, rows)
    }

    /// The channel chip: the notice, the installer's error and the one action.
    fn footer_chip(&self, footer: &RailFooter, cx: &mut Context<Self>) -> AnyElement {
        let link = self.dashboard.clone();
        let start = cx.listener(move |_rail, _ev: &ClickEvent, _window, cx| {
            link.act(cx, move |dash, cx| dash.rail_start_daemon(cx));
        });
        let shown = palette::current();
        let mut chip = div()
            .id("channel-chip")
            .flex()
            .flex_col()
            .gap_1()
            .mt_auto()
            .w_full()
            .min_w_0()
            .flex_none()
            .p_1p5()
            .rounded_md()
            .border_1()
            .border_color(rgb(shown.track))
            .bg(rgb(shown.panel_hi))
            .text_xs()
            .text_color(rgb(shown.text_muted))
            .child(footer.line.clone());
        if let Some(err) = &footer.error {
            chip = chip.child(div().text_color(rgb(shown.red)).child(err.clone()));
        }
        chip.child(
            div()
                .id("channel-chip-start")
                .text_color(rgb(shown.accent))
                .cursor_pointer()
                .hover(|s| s.text_color(rgb(shown.text)))
                .child(footer.action.clone())
                .on_click(start),
        )
        .into_any_element()
    }

    /// The button the rail header carries (#2969): the sidebar toggle, at the
    /// end of the brand row. One line of chrome, so the rail's first row starts
    /// where the brand ends instead of under a band of empty width.
    ///
    /// The three-dot menu that used to sit beside it is gone (#3338): its only
    /// job was opening the plan chips, and the funnel on the Recents heading
    /// does that now, one row down and named by the list it filters.
    fn header_buttons(&self, cx: &mut Context<Self>) -> AnyElement {
        let pal = palette::current();
        let hide_rail = {
            let link = self.dashboard.clone();
            cx.listener(move |_rail, _ev: &ClickEvent, _window, cx| {
                link.act(cx, move |dash, cx| dash.toggle_rail(cx));
            })
        };
        div()
            .id("rail-header-buttons")
            .flex()
            .flex_row()
            .flex_none()
            .items_center()
            .gap_0p5()
            .child(
                header_button(
                    "rail-header-sidebar",
                    sessions::sidebar_icon(1.0, pal.text_muted),
                )
                .on_click(hide_rail),
            )
            .into_any_element()
    }

    /// The five nav cards (#3338), folded to "+ New" alone when the user folded
    /// them. Each row carries its own listener; the styling lives in
    /// `sessions::nav_row`, so the four flat rows cannot drift apart.
    fn nav_rows(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let pal = palette::current();
        let link = self.dashboard.clone();
        let mut rows: Vec<AnyElement> = Vec::with_capacity(5);

        let fold = {
            let link = link.clone();
            cx.listener(move |_rail, _ev: &ClickEvent, _window, cx| {
                // The chevron sits inside the New row, and a click bubbles: the
                // fold is the one the press meant, so it stops there.
                cx.stop_propagation();
                link.act(cx, move |dash, cx| dash.rail_toggle_nav(cx));
            })
        };
        let new_chat = {
            let link = link.clone();
            cx.listener(move |_rail, _ev: &ClickEvent, _window, cx| {
                link.act(cx, move |dash, cx| dash.new_conversation(cx));
            })
        };
        // The fold chevron is a press of its own inside the "+ New" row, so a
        // user who wants a conversation gets one and a user who wants the
        // column back gets that instead.
        rows.push(
            sessions::nav_row(
                "rail-nav-new",
                sessions::plus_icon(1.0, sessions::nav_row_ink(true, true)),
                "New",
                true,
                true,
            )
            .child(
                div()
                    .id("rail-nav-fold")
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .p_0p5()
                    .rounded_sm()
                    .cursor_pointer()
                    .hover(|d| d.bg(rgb(pal.panel)))
                    .on_click(fold)
                    .child(sessions::chevron_icon(
                        0.85,
                        pal.text_muted,
                        !self.frame.nav_collapsed,
                    )),
            )
            .on_click(new_chat)
            .into_any_element(),
        );

        if self.frame.nav_collapsed {
            return rows;
        }

        let search = {
            let link = link.clone();
            cx.listener(move |_rail, _ev: &ClickEvent, _window, cx| {
                link.act(cx, move |dash, cx| dash.arm_rail_filter(cx));
            })
        };
        let projects = {
            let link = link.clone();
            cx.listener(move |_rail, _ev: &ClickEvent, _window, cx| {
                link.act(cx, move |dash, cx| {
                    // A second click on an open door goes back to the chat,
                    // the same way the keys leave these screens.
                    if dash.screen == crate::Screen::Projects {
                        dash.close_projects(cx);
                    } else {
                        dash.open_projects(cx);
                    }
                });
            })
        };
        let files = {
            let link = link.clone();
            cx.listener(move |_rail, _ev: &ClickEvent, _window, cx| {
                link.act(cx, move |dash, cx| dash.toggle_files(cx));
            })
        };
        let schedules = {
            let link = link.clone();
            cx.listener(move |_rail, _ev: &ClickEvent, _window, cx| {
                link.act(cx, move |dash, cx| {
                    if dash.screen == crate::Screen::MissionControl {
                        dash.close_mission_control(cx);
                    } else {
                        dash.open_mission_control_panel(
                            crate::mission_control::Panel::Schedule,
                            cx,
                        );
                    }
                });
            })
        };

        let flat_ink = sessions::nav_row_ink(false, true);
        rows.push(
            sessions::nav_row(
                "rail-nav-search",
                sessions::search_icon(1.0, flat_ink),
                "Search",
                false,
                true,
            )
            .on_click(search)
            .into_any_element(),
        );
        rows.push(
            sessions::nav_row(
                "rail-nav-projects",
                sessions::projects_icon(1.0, flat_ink),
                "Projects",
                false,
                true,
            )
            .on_click(projects)
            .into_any_element(),
        );

        let files_ink = sessions::nav_row_ink(false, self.frame.files_enabled);
        let files_row = sessions::nav_row(
            "rail-nav-files",
            sessions::files_icon(1.0, files_ink),
            "Files",
            false,
            self.frame.files_enabled,
        );
        rows.push(
            if self.frame.files_enabled {
                files_row.on_click(files)
            } else {
                files_row
            }
            .into_any_element(),
        );

        rows.push(
            sessions::nav_row(
                "rail-nav-schedules",
                sessions::clock_icon(1.0, flat_ink),
                "Schedules",
                false,
                true,
            )
            .on_click(schedules)
            .into_any_element(),
        );

        rows
    }

    /// The funnel on the Recents heading (#3338): the door to the plan chips.
    /// It wears the accent while a non-default filter hides rows, so a closed
    /// panel never silently filters.
    fn funnel_button(&self, cx: &mut Context<Self>) -> AnyElement {
        let pal = palette::current();
        let ink = if sessions::filter_is_active(&self.frame.filter) {
            pal.accent
        } else {
            pal.text_muted
        };
        let toggle = {
            let link = self.dashboard.clone();
            cx.listener(move |_rail, _ev: &ClickEvent, _window, cx| {
                link.act(cx, move |dash, cx| dash.rail_toggle_filter_menu(cx));
            })
        };
        header_button("rail-filter-toggle", sessions::filter_icon(1.0, ink))
            .on_click(toggle)
            .into_any_element()
    }

    /// The rail filter menu (#2719, #2787): the chip row the header's menu
    /// button opens, the plan-state chips plus the cron/RSI toggle. It sits
    /// directly under the brand row and paints only while the panel is open.
    fn filter_control(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.frame.filter_open {
            return None;
        }
        let rail_filter = self.frame.filter;
        let link = self.dashboard.clone();
        let plan_chips: [(&'static str, &'static str, sessions::PlanFilter); 4] = [
            ("rail-filter-all", "all", sessions::PlanFilter::All),
            ("rail-filter-active", "active", sessions::PlanFilter::Active),
            ("rail-filter-done", "done", sessions::PlanFilter::Done),
            (
                "rail-filter-noplan",
                "no plan",
                sessions::PlanFilter::NoPlan,
            ),
        ];
        let mut chips = div().flex().flex_row().items_center().gap_0p5();
        for (id, label, plan) in plan_chips {
            let pick = {
                let link = link.clone();
                cx.listener(move |_rail, _ev: &ClickEvent, _window, cx| {
                    link.act(cx, move |dash, cx| dash.rail_set_plan_filter(plan, cx));
                })
            };
            chips = chips
                .child(sessions::filter_chip(id, label, rail_filter.plan == plan).on_click(pick));
        }
        let auto = {
            let link = link.clone();
            cx.listener(move |_rail, _ev: &ClickEvent, _window, cx| {
                link.act(cx, move |dash, cx| dash.rail_toggle_automation(cx));
            })
        };
        chips = chips.child(
            sessions::filter_chip("rail-filter-auto", "auto", rail_filter.show_automation)
                .on_click(auto),
        );
        Some(
            div()
                .id("rail-filter-menu")
                .flex()
                .flex_col()
                .items_end()
                .gap_0p5()
                .child(chips)
                .into_any_element(),
        )
    }

    /// The logo made the door to the crabs (#3250): a click on the logo or on
    /// its arrow folds the list under the brand row, and the list is there
    /// only while it is unfolded.
    fn crab_brand(
        &self,
        crabs: &crate::instance_strip::StripFrame,
        cx: &mut Context<Self>,
    ) -> sessions::BrandCrabs {
        let pal = palette::current();
        // The logo sits on the window's drag handle (#3014), so the press is
        // kept as a press on the button instead of starting a window move.
        let logo = crate::window_controls::inside_drag_handle(div().id("rail-crab-logo"))
            .flex()
            .items_center()
            .justify_center()
            .size_full()
            .rounded_sm()
            .cursor_pointer()
            .hover(|d| d.bg(rgb(palette::current().panel_hi)))
            .on_click(cx.listener({
                let link = self.dashboard.clone();
                move |_rail, _ev: &ClickEvent, _window, cx| {
                    link.act(cx, move |dash, cx| dash.toggle_crab_list(cx));
                }
            }))
            .child(crate::icon::banner_logo())
            .into_any_element();
        let arrow = header_button(
            "rail-crab-arrow",
            div()
                .text_xs()
                .text_color(rgb(pal.text_muted))
                .child(SharedString::from(if crabs.open { "▾" } else { "▸" })),
        )
        .on_click(cx.listener({
            let link = self.dashboard.clone();
            move |_rail, _ev: &ClickEvent, _window, cx| {
                link.act(cx, move |dash, cx| dash.toggle_crab_list(cx));
            }
        }))
        .into_any_element();
        sessions::BrandCrabs {
            logo,
            arrow,
            list: crabs.open.then(|| self.crab_list(crabs, cx)),
        }
    }

    /// The unfolded list: just the row that pairs a new crab (#3411). The
    /// crabs themselves live in the rail as collapsible session cards, so
    /// listing them here too would draw every paired crab twice.
    fn crab_list(
        &self,
        crabs: &crate::instance_strip::StripFrame,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        div()
            .id("rail-crab-list")
            .flex()
            .flex_col()
            .w_full()
            .py_1()
            .border_b_1()
            .border_color(rgb(palette::current().panel_hi))
            .child(self.crab_pair_row(crabs.pairing, cx))
            .into_any_element()
    }

    /// The row shape every crab shares: its square, its name, and the accent
    /// on the crab the window holds.
    fn crab_row_shell(id: SharedString, held: bool) -> Stateful<Div> {
        let pal = palette::current();
        div()
            .id(id)
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .w_full()
            .px_3()
            .py_1()
            .cursor_pointer()
            .text_sm()
            .text_color(rgb(if held { pal.accent } else { pal.text }))
            .when(held, |d| d.bg(rgb(pal.panel_hi)))
            .when(!held, |d| {
                d.hover(|d| d.bg(rgb(palette::current().panel_hi)))
            })
    }

    /// One crab's collapsible card header (#3411).
    ///
    /// A left click folds or unfolds the card; it does not take the crab,
    /// because the card's sessions are the way into its conversations. The
    /// right click is the crab's own menu, exactly the one the flat rows
    /// offered: this machine's mark menu on the home card, the paired crab's
    /// card (open, change icon, new address, forget) on its own.
    fn crab_group_header(&self, group: &CrabGroupFrame, cx: &mut Context<Self>) -> AnyElement {
        let host = group.host_id.clone();
        let link = self.dashboard.clone();
        let toggle = cx.listener(move |_rail, _ev: &ClickEvent, _window, cx| {
            let host = host.clone();
            link.act(cx, move |dash, cx| dash.crab_group_toggle(host, cx));
        });
        let menu_host = group.host_id.clone();
        let link = self.dashboard.clone();
        let ask = cx.listener(move |_rail, ev: &MouseDownEvent, _window, cx| {
            let at = ev.position;
            let menu_host = menu_host.clone();
            link.act(cx, move |dash, cx| match menu_host {
                Some(host_id) => dash.instance_badge_menu(&host_id, at, cx),
                None => dash.instance_mark_menu(at, cx),
            });
        });
        let id = SharedString::from(format!(
            "rail-crab-group-{}",
            group.host_id.as_deref().unwrap_or("home")
        ));
        let chevron = SharedString::from(if group.folded { "▸" } else { "▾" });
        let square = match &group.badge {
            Some(badge) => crate::instance_strip::badge_square(badge, group.held),
            None => crate::instance_strip::home_square(group.held),
        };
        let mut shell = Self::crab_row_shell(id, group.held)
            .on_click(toggle)
            .on_mouse_down(MouseButton::Right, ask)
            .child(
                div()
                    .flex_none()
                    .text_size(rems(0.625))
                    .text_color(rgb(palette::current().text_muted))
                    .child(chevron),
            )
            .child(square)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .child(group.label.clone()),
            );
        if let Some(count) = group.count {
            // The session count the reference mockup carries: a quiet number
            // at the card's right edge, never a pill that fights the accent.
            shell = shell.child(
                div()
                    .flex_none()
                    .text_size(rems(0.6875))
                    .text_color(rgb(palette::current().text_muted))
                    .child(SharedString::from(count.to_string())),
            );
        }
        shell.into_any_element()
    }

    /// "pair a crab": the pairing form.
    fn crab_pair_row(&self, pressed: bool, cx: &mut Context<Self>) -> AnyElement {
        let link = self.dashboard.clone();
        let pair = cx.listener(move |_rail, _ev: &ClickEvent, _window, cx| {
            link.act(cx, move |dash, cx| dash.instance_add_clicked(cx));
        });
        Self::crab_row_shell(SharedString::from("rail-crab-pair"), false)
            .text_color(rgb(palette::current().text_muted))
            .on_click(pair)
            .child(crate::instance_strip::pair_square(pressed))
            .child(div().flex_1().min_w_0().truncate().child("pair a crab"))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rail_activity::Badge;

    /// One chip: `badge`, `ring` and `plan` are the three in-flight signals.
    fn kid(id: u128, badge: bool, ring: bool, plan: bool) -> RailTopic {
        RailTopic {
            id: uuid::Uuid::from_u128(id),
            title: SharedString::from(format!("topic-{id}")),
            mark: rail_activity::RowState {
                badge: badge.then_some(Badge::Live),
                ring,
            },
            selected: false,
            plan: plan.then_some((1, 4)),
        }
    }

    fn shown(mask: &[bool]) -> Vec<usize> {
        mask.iter()
            .enumerate()
            .filter(|(_, shown)| **shown)
            .map(|(i, _)| i)
            .collect()
    }

    #[test]
    fn a_folded_strip_shows_the_three_leading_chips() {
        // #3020: the plain case is still three, so a card with nothing running
        // reads exactly as it did before the fold rule existed.
        let kids: Vec<RailTopic> = (0..5).map(|i| kid(i, false, false, false)).collect();
        assert_eq!(shown(&folded_mask(&kids)), vec![0, 1, 2]);
    }

    #[test]
    fn a_folded_strip_keeps_a_busy_chip_past_the_budget() {
        // #3020: the chip the reader needs is the one with work in flight, so
        // it keeps its place even when three idle chips sit in front of it.
        // The budget is three chips in total, so the busy fourth takes a slot
        // from the idle third instead of widening the strip (#3020).
        let kids = vec![
            kid(0, false, false, false),
            kid(1, false, false, false),
            kid(2, false, false, false),
            kid(3, true, false, false),
            kid(4, false, false, false),
        ];
        assert_eq!(shown(&folded_mask(&kids)), vec![0, 1, 3]);
    }

    #[test]
    fn a_folded_strip_keeps_every_live_chip_and_folds_idle_ones() {
        // #3020: topics with work in flight all stay visible, and the idle
        // chips on either side are what the "+N" pill hides. A plan bar alone
        // is not work in flight (#3106), so it folds with the idle ones.
        let kids = vec![
            kid(0, false, false, false),
            kid(1, true, false, false),
            kid(2, false, true, false),
            kid(3, false, false, true),
            kid(4, true, false, false),
            kid(5, false, false, false),
        ];
        assert_eq!(shown(&folded_mask(&kids)), vec![1, 2, 4]);
    }

    #[test]
    fn every_live_signal_keeps_a_chip_and_a_plan_bar_does_not() {
        // #3020: a spinner and a plan waiting for approval are the two reasons
        // the reader may need the chip. #3106: a progress bar is state, not
        // work in flight, so on its own it never keeps a chip.
        assert!(chip_in_flight(&kid(0, true, false, false)), "a live turn");
        assert!(
            chip_in_flight(&kid(1, false, true, false)),
            "a waiting plan"
        );
        assert!(
            !chip_in_flight(&kid(2, false, false, true)),
            "a plan bar alone is not work in flight"
        );
        assert!(
            !chip_in_flight(&kid(3, false, false, false)),
            "an idle topic folds with the rest"
        );
    }

    #[test]
    fn the_mask_answers_for_every_chip_it_is_given() {
        // #3020: `chip_strip` zips the mask with the kids, so a mask shorter
        // than the list would silently drop chips from a folded strip and one
        // longer would be ignored. The length is the contract.
        let kids: Vec<RailTopic> = (0..6).map(|i| kid(i, false, false, false)).collect();
        let folded = folded_mask(&kids);
        assert_eq!(folded.len(), kids.len());
        assert_eq!(shown(&folded), vec![0, 1, 2]);
    }
}
