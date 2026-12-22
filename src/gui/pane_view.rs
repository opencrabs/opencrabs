//! One split pane as an entity of its own (#2805).
//!
//! Every pane's state used to sit in a map on the window, so the window was
//! the only thing that could repaint: a row landing in one leaf, a plan task
//! settling in another, or a scroll tick in a third all went through
//! `Dashboard::notify` and redrew the whole wall. Lifting the state into a
//! `PaneView` entity gives each leaf a repaint of its own.
//!
//! The state itself does not change. `title`, `transcript`, `scroll`, `follow`,
//! `editor`, `plan`, `plan_for`, `live`, `busy`, `cancel` and `copy_drag` were
//! per-leaf before this module existed and stay per-leaf after it (#2438,
//! #2530, #2614, #2623, #2685).
//!
//! A leaf cannot reach the window's map from its own `Context`, so what it
//! needs from the window travels one of two ways: state that must be written
//! before the frame (the width the walk measured) arrives as a field, and
//! everything else (which leaf holds the keyboard, whether a queue is folded,
//! which plan is open) is read back through a weak handle to the window. The
//! same handle is what the leaf's listeners report through, so a tap inside a
//! pane is answered by the window that owns it.

use gpui::{
    AnyElement, App, ClickEvent, Context, Div, Entity, IntoElement, MouseButton, MouseDownEvent,
    Render, ScrollHandle, ScrollWheelEvent, SharedString, WeakEntity, Window, div, prelude::*, px,
    rgb,
};
use opencrabs::brain::tools::suggest_options::SuggestionItem;
use opencrabs::ui_core::pane_tree::{DropHalf, drop_half};
use opencrabs::ui_core::scroll::{Follow, scrolled_from_top, wheel_releases_follow};
use std::collections::HashMap;
use std::rc::Rc;
use uuid::Uuid;

use crate::agent_bridge;
use crate::chat_leaf;
use crate::composer_view::options_strip;
use crate::dashboard_panes::SplitTree;
use crate::editor;
use crate::middle_scroll;
use crate::palette;
use crate::pane_chrome::{
    CONVERSATION_FLOOR, PaneFooterPart, UNFOCUSED_PANE_OPACITY, drop_indicator, focus_ring_color,
    pane_composer_dim, pane_footer, pane_header, witness_conversation_height,
};
use crate::plan_strip;
use crate::transcript::{self, ClickHandler, CopyDrag, TranscriptState};
use crate::{Dashboard, PaneDrag, wheel_dy};

/// One pane beside the window's own chat: its transcript, its scroll and
/// everything that belongs to the conversation it draws (#2438).
///
/// Where the pane sits, how much space it holds and which session it shows
/// still live in the pane tree, so a leaf carries neither a layout nor a
/// place of its own (#2472). What it carries is the state a conversation
/// keeps while it is on screen.
pub(crate) struct PaneView {
    /// The conversation this leaf draws. The window's map is keyed by the same
    /// id, but a leaf needs it for its own listeners, which run with no map in
    /// hand.
    pub(crate) session: Uuid,
    /// The session's title as the rail shows it, for the pane header.
    pub(crate) title: String,
    pub(crate) transcript: TranscriptState,
    pub(crate) scroll: ScrollHandle,
    /// This pane's own bottom-follow state (#2685), per leaf like every other
    /// piece of pane chrome.
    pub(crate) follow: Follow,
    /// The pane's own composer (#2530). What is typed here stays with the pane
    /// it was typed into, so moving focus never carries a draft across.
    pub(crate) editor: Entity<editor::Editor>,
    /// The pane's own plan strip, read from its session's plan file and cached
    /// by mtime like the window's.
    pub(crate) plan: plan_strip::PlanStripState,
    /// Which session the strip's path was resolved for, so the DB lookup runs
    /// once per pane rather than once per frame.
    pub(crate) plan_for: Option<Uuid>,
    /// The turn this pane is running (#2614). A leaf owns its own stream, so
    /// sending here never repaints the window's conversation.
    pub(crate) live: transcript::LiveTurn,
    /// Whether this pane's turn is in flight: its composer takes a queue
    /// instead of starting a second one, exactly as the window does.
    pub(crate) busy: bool,
    /// The token that cancels THIS pane's turn, so `/stop` in one leaf leaves
    /// the other running.
    pub(crate) cancel: Option<tokio_util::sync::CancellationToken>,
    /// The wait a stopped turn's leaf hangs on until the ledger holds its stop
    /// marker (#3444). Armed when the stop settles, cleared when a read sees
    /// the marker or the budget runs out. `None` while nothing is waiting.
    pub(crate) stop_settle: Option<transcript::StoppedWait>,
    /// The prompt size the provider last reported for this conversation, and
    /// the window it runs against (#2854).
    ///
    /// A pane's live card printed only the call count and the clock because the
    /// footer skips the ctx segment when the window is zero, and every pane was
    /// handed a default. The budget belongs to the conversation, not to the
    /// window the user happens to be reading.
    pub(crate) ctx_used: Option<u32>,
    pub(crate) ctx_max: u32,
    /// This pane's own drag-to-copy state (#2623). A pane transcript used to
    /// be built with default hooks, which leave `drag: None`, so every pane
    /// had no anchor, no highlight and no release handler: the gesture was
    /// dead the moment a second pane existed. It cannot share the window's
    /// either, because the row text is stored by ordinal and two panes plus
    /// the window all count rows from zero.
    pub(crate) copy_drag: Rc<CopyDrag>,
    /// The row being rewritten in this pane, and the field it is rewritten
    /// in (#2826). The edit handlers were minted from the window's own
    /// transcript, so only the chat leaf ever grew a pencil: every other pane
    /// drew its user rows with no affordance at all. A pane owns its rows, so
    /// it owns the field too, and the field is drawn in the row's card rather
    /// than in the pane's composer.
    pub(crate) edit: Option<chat_leaf::InlineEdit>,
    /// The window this leaf belongs to. The wheel hook reports through it,
    /// because a tick that releases this pane's follow is a change to the
    /// window's pane map and a leaf's own context cannot reach that.
    window: WeakEntity<Dashboard>,
    /// The width the walk measured for this leaf, written each frame it
    /// changes. `Render` takes no arguments beyond the window and the leaf's
    /// own context, so the number has to arrive as state.
    width: f32,
    /// The window-owned half of this leaf's frame, folded into one number
    /// (#2805).
    ///
    /// A pane is inserted through gpui's cached view path, so a pane that was
    /// not notified replays its last prepaint instead of drawing again. Every
    /// value its draw reads from outside itself, the keyboard owner, the
    /// status row, the drop band, the topic strip, the queue, the offers, the
    /// plan file and its own width, is what the walk hashes here. A difference
    /// is the only thing that redraws a pane the user did not touch.
    stamp: u64,
}

impl PaneView {
    /// Build one leaf's state. `width` starts at the window's content width
    /// and is corrected by the first walk that measures the leaf.
    pub(crate) fn new(
        session: Uuid,
        title: String,
        editor: Entity<editor::Editor>,
        copy_drag: Rc<CopyDrag>,
        width: f32,
        ctx_max: u32,
        window: WeakEntity<Dashboard>,
    ) -> Self {
        Self {
            session,
            title,
            transcript: TranscriptState {
                session: Some(session),
                ..Default::default()
            },
            scroll: ScrollHandle::new(),
            follow: Follow::new(),
            editor,
            plan: plan_strip::PlanStripState::default(),
            plan_for: Some(session),
            live: transcript::LiveTurn::default(),
            busy: false,
            cancel: None,
            stop_settle: None,
            ctx_used: None,
            ctx_max,
            copy_drag,
            edit: None,
            window,
            width,
            stamp: 0,
        }
    }

    /// Hand this leaf the frame the walk resolved for it (#2624, #2805).
    ///
    /// The width comes from the tree's shares, so a narrow column wraps its
    /// transcript to its own width instead of the window's. The stamp covers
    /// everything else the draw reads from the window, and a different stamp
    /// is what redraws a pane that was cached. The plan file is re-read here on
    /// its stamp, because a cached pane never reaches the refresh in its own
    /// draw (#2691).
    pub(crate) fn sync_frame(&mut self, width: f32, stamp: u64, cx: &mut Context<Self>) {
        self.width = width;
        let before = self.plan.file_stamp();
        self.plan.refresh();
        if self.stamp == stamp && self.plan.file_stamp() == before {
            return;
        }
        self.stamp = stamp;
        cx.notify();
    }

    /// Snap this leaf's transcript to its newest row only while the reader is
    /// still following: a reader who scrolled up keeps their place while rows
    /// land under them (#2685, #2698).
    pub(crate) fn snap_if_following(&mut self) {
        let offset = scrolled_from_top(f32::from(self.scroll.offset().y));
        let max = f32::from(self.scroll.max_offset().height);
        if self.follow.update(offset, max) {
            self.scroll.scroll_to_bottom();
        }
    }
}

impl PaneView {
    /// The strips and the composer this pane draws under its conversation
    /// (#2530, #2805): its plan card, its queue, the follow-up offers made to
    /// it, the detached task running for it, and its own input.
    ///
    /// The window still owns the state these read (which leaf holds the
    /// keyboard, whether a queue is folded, which plan is open), so the pane
    /// reads it through its weak handle and mints its listeners against the
    /// same handle. Nothing here is built by the walk and handed over: the
    /// column, its ids and its handlers all belong to the leaf.
    /// The column also hands back the rows that belong under the pane's last
    /// turn (#3139). They are built here because the pane's offers and its plan
    /// are read from the window that owns them, and the caller draws them
    /// inside the transcript's own scroll.
    fn chrome(&mut self, window: &Window, cx: &mut Context<Self>) -> (Div, Vec<AnyElement>) {
        // The strips share one box that may shrink and clip (#2980), and the
        // composer is appended after it so the input is never the row that
        // gets cut. `flex_none` on the column as a whole is what let the
        // strips ask for more height than the pane has and paint past its
        // bottom edge, over the footer and the pane under it.
        let mut col = div().flex().flex_col().flex_shrink().min_h_0().gap_2();
        // The strips are cards in the conversation's column, not bands of the
        // pane (#3117). The transcript pads half a rem on each side and every
        // row it draws starts there, so a card drawn flush to the pane's edge
        // came out wider than the messages above it and the two columns read as
        // two different screens. The box spends that half rem once for all of
        // them, the same step `session_row` takes in the unsplit chat, and the
        // cards inside keep their own padding.
        let mut above = div()
            .flex()
            .flex_col()
            .flex_shrink()
            .min_h_0()
            .px_2()
            .overflow_hidden()
            .gap_2();
        let mut above_used = false;
        // The upgraded handle is the window's state, named apart from the
        // `&Window` the plan cards measure their text with (#3124): the two
        // were one name, and the shadowing handed the entity to a call that
        // wanted the frame.
        let Some(owner) = self.window.upgrade() else {
            return (col, Vec::new());
        };
        let session = self.session;
        // The window's own answers, read once, so its state is not borrowed
        // while the strips are built.
        let (panes, expanded, queue_expanded, topic_idle, focused, running, forwarding) = {
            let win = owner.read(cx);
            (
                win.panes
                    .as_ref()
                    .map(|tree| tree.leaves().len())
                    .unwrap_or(1),
                win.plan_expanded.contains(&session),
                win.composer.queue_expanded,
                win.topic_draft.is_none(),
                win.split_focus() == Some(session),
                win.frame_tasks.get(&session).cloned(),
                win.forward_pick.is_some() && win.forward_leaf == Some(session),
            )
        };
        // Which row of this pane's offer the keyboard stands on, if it is this
        // pane's offer at all (#3101). Read on its own, so the facts above keep
        // the shape they had and this stays one pane's business.
        let option_at = owner
            .read(cx)
            .options_focus
            .filter(|(armed, _)| *armed == session)
            .map(|(_, at)| at);
        // How much plan this pane can read (#2624): a wall of panes keeps a
        // bar, a pair keeps the running task and the next one or two. The
        // width is the one the walk measured for this leaf.
        let pane_h = plan_strip::pane_height_budget(panes, window);
        let density = plan_strip::pane_density(panes, self.width, pane_h);
        // The plan file is re-read on this path, with its mtime as the cache
        // key: a rewritten plan redraws on the next frame.
        self.plan.refresh();
        // A plan waiting on approval is the one card a pane must not lose in a
        // split (#2755): it is the only place the tap lives. Its scope row
        // (#3542) is keyed on the plan the card is showing, so the plan is
        // read after the refresh above, and the open set is the window's.
        let scope_plan = self.plan.document().map(|plan| plan.id);
        let scope_open =
            scope_plan.is_some_and(|plan| owner.read(cx).plan_scope_expanded.contains(&plan));
        let actions = plan_strip::PlanActions {
            on_approve: self.plan_tap("/execute"),
            on_discard: self.plan_tap("/discard"),
            on_toggle_scope: self.plan_scope_tap(scope_plan),
        };
        // The offers and the live plan card are rows of the conversation now
        // (#3139): they scroll with the pane's history instead of holding the
        // bottom of it, the way the window's chat already does. The order is
        // the chat's order: the offers waiting on a click, then the plan the
        // work belongs to.
        let mut pane_rows: Vec<AnyElement> = Vec::new();
        let queued = agent_bridge::queue_snapshot(session);
        let weak = self.window.clone();
        if let Some(card) = crate::composer_chrome::queue_card(
            &queued,
            queue_expanded,
            SharedString::from(format!("queue-strip-{session}")),
            true,
            move |_ev: &MouseDownEvent, _window: &mut Window, cx: &mut App| {
                let _ = weak.update(cx, |this, cx| {
                    this.composer.queue_expanded = !this.composer.queue_expanded;
                    cx.notify();
                });
            },
        ) {
            above = above.child(card);
            above_used = true;
        }
        // The follow-up offer is a row of the conversation now (#3139): it is
        // drawn under the pane's last turn, which is where the click that sends
        // it comes from (#2708).
        let offers = agent_bridge::options_snapshot(session);
        if !offers.is_empty() {
            let rows: Vec<(SuggestionItem, ClickHandler)> = offers
                .into_iter()
                .map(|item| {
                    let label = item.label.clone();
                    let weak = self.window.clone();
                    let pick: ClickHandler = Rc::new(
                        move |_ev: &ClickEvent, _window: &mut Window, cx: &mut App| {
                            cx.stop_propagation();
                            agent_bridge::options_take(session);
                            let _ = weak.update(cx, |this, cx| {
                                // A click is the pointer's Enter: the ring goes
                                // with the offer it was standing on (#3101).
                                this.options_focus = None;
                                this.send_turn_to(session, label.clone(), None, cx);
                            });
                        },
                    );
                    (item, pick)
                })
                .collect();
            pane_rows.push(options_strip(&rows, option_at).into_any_element());
        }
        // The plan card is the last row of the pane's conversation: it is the
        // thing the work belongs to, so it sits under the offers and scrolls
        // away with the history. A click trades the conversation's room for the
        // whole checklist, per pane (#2624). The handler stops the event so the
        // press does not also hand the leaf the keyboard. While the pane's own
        // turn runs `/execute` refuses, so the card has nothing to press
        // (#3514).
        if let Some(view) = self
            .plan
            .editing_view(self.busy, Some(&actions), scope_open, window)
            .or_else(|| self.plan.pane_view(density, expanded, window))
        {
            let weak = self.window.clone();
            pane_rows.push(
                view.id(SharedString::from(format!("plan-strip-{session}")))
                    .on_mouse_down(
                        MouseButton::Left,
                        move |_ev: &MouseDownEvent, _window: &mut Window, cx: &mut App| {
                            cx.stop_propagation();
                            let _ = weak.update(cx, |this, cx| this.toggle_pane_plan(session, cx));
                        },
                    )
                    .into_any_element(),
            );
        }
        if let Some(label) = running
            && let Some(area) =
                owner.update(cx, |win, cx| win.task_area(session, label.as_ref(), cx))
        {
            above = above.child(area);
            above_used = true;
        }
        // The strips take their room from the conversation before the input
        // does, and an empty box adds no row at all (#2980).
        if above_used {
            col = col.child(above);
        }
        // The pane holding the keyboard draws the real composer; the others
        // show the draft they hold, dimmed and inert, which is the same
        // "disabled while unfocused" language the rest of the split uses. The
        // popups that hang over the input travel with it, and they read the
        // field of the pane that owns the keyboard, not the chat underneath it
        // (#2530, #2610). A forward opened from this leaf swaps its composer
        // for the destination picker, the same placement the chat uses.
        let composer = if forwarding {
            owner.update(cx, |win, cx| win.forward_picker(cx))
        } else if focused {
            let popup = crate::composer_chrome::popup(self.editor.read(cx), topic_idle);
            div()
                .flex()
                .flex_col()
                .flex_none()
                .gap_2()
                .children(popup)
                .child(self.editor.clone())
                .into_any_element()
        } else {
            let draft = self.editor.read(cx).content.clone();
            pane_composer_dim(draft, session, false, self.window.clone())
        };
        // The field closes the pane's column as its last row, one step under
        // the cards above it (#3117). That step is the column's own `gap_2`,
        // the same 8 the unsplit session keeps above its composer card, and it
        // is why nothing here pads the composer's top: a second gutter on the
        // field would make the two surfaces disagree about the step between
        // them the way the old full-bleed cards did.
        (col.child(composer), pane_rows)
    }

    /// One tap on the approval card (#2755): the pane sends the same command
    /// the terminal and Telegram send, through the window that owns it.
    fn plan_tap(&self, command: &'static str) -> ClickHandler {
        let weak = self.window.clone();
        let session = self.session;
        Rc::new(
            move |_ev: &ClickEvent, _window: &mut Window, cx: &mut App| {
                cx.stop_propagation();
                let _ = weak.update(cx, |this, cx| {
                    this.send_turn_to(session, command.to_string(), None, cx);
                });
            },
        )
    }

    /// The scope row of the approval card (#3542): the pane asks the window
    /// that owns the open set, so a plan opened here is open wherever its card
    /// is drawn. `plan` is the plan the card was built for; with none there is
    /// no row to press, and the tap does nothing.
    fn plan_scope_tap(&self, plan: Option<Uuid>) -> ClickHandler {
        let weak = self.window.clone();
        Rc::new(
            move |_ev: &ClickEvent, _window: &mut Window, cx: &mut App| {
                cx.stop_propagation();
                let Some(plan) = plan else {
                    return;
                };
                let _ = weak.update(cx, |this, cx| this.toggle_plan_scope(plan, cx));
            },
        )
    }
}

impl Render for PaneView {
    /// The leaf's whole box: its conversation, the strips and the composer
    /// under it, its name, its topics, its status row and the band a dragged
    /// pane would land on (#2612, #2624, #2683, #2687).
    ///
    /// The walk used to build this frame around the pane's state. It belongs
    /// here because everything in it is the pane's own: which conversation it
    /// shows, whether it holds the keyboard, whether the pointer is dragging a
    /// pane over it. The walk is left with the tree.
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let weak = self.window.clone();
        let session = self.session;
        // Separate weak handles for the closures built in this same frame.
        let edit_window = self.window.clone();
        let middle_window = self.window.clone();
        let wheel = move |ev: &ScrollWheelEvent, _window: &mut Window, cx: &mut App| {
            if !wheel_releases_follow(wheel_dy(&ev.delta)) {
                return;
            }
            let _ = weak.update(cx, |this, cx| {
                this.release_pane_follow(session, cx);
                cx.notify();
            });
        };
        let middle_click: transcript::PressHandler = Rc::new(
            move |ev: &MouseDownEvent, _window: &mut Window, cx: &mut App| {
                let _ = middle_window.update(cx, |this, cx| {
                    this.middle_scroll_down(
                        middle_scroll::MiddleScrollTarget::Pane(session),
                        ev.position,
                        cx,
                    );
                });
            },
        );
        let Some(owner) = self.window.upgrade() else {
            return div().into_any_element();
        };
        // The keyboard owner and the status row are the window's answers, so
        // they are read from it rather than guessed here.
        let (focused, footer, landing) = {
            let win = owner.read(cx);
            // The footer is built once per frame for every leaf (#2899), so
            // the pane reads the one the walk already resolved instead of
            // taking the bridge lock again on its own draw.
            let footer = win.frame_footers.get(&session).cloned().unwrap_or_default();
            (
                win.split_focus() == Some(session),
                footer,
                // Where a dragged pane would land if released here (#2683):
                // only the target draws a band, and only while one is in
                // flight.
                win.pane_drop
                    .filter(|(target, _)| *target == session)
                    .map(|(_, half)| half),
            )
        };
        // Settled and live cards act on this leaf's own transcript state. An
        // empty handler map left every split-pane card inert (#2855).
        let mut fold_handlers: HashMap<String, transcript::ClickHandler> = HashMap::new();
        for anchor in self.transcript.anchors() {
            let key = anchor.clone();
            let handler = cx.listener(move |this, _ev: &ClickEvent, _window, cx| {
                this.transcript.toggle_turn(&key);
                cx.notify();
            });
            fold_handlers.insert(anchor, Rc::new(handler));
        }
        let live_click: transcript::ClickHandler =
            Rc::new(cx.listener(|this, ev: &ClickEvent, _window, cx| {
                // A copy-drag release is not a request to fold the card (#2678).
                if let gpui::ClickEvent::Mouse(click) = ev
                    && (click.up.position - click.down.position).magnitude() > 2.0
                {
                    return;
                }
                this.transcript.live_expanded = !this.transcript.live_expanded;
                cx.notify();
            }));
        // The pane owns its transcript state, so the click that loads the next
        // window of turns is minted here (#2805).
        let older_click: transcript::ClickHandler =
            Rc::new(cx.listener(|this, _ev: &ClickEvent, _window, cx| {
                if this.transcript.load_older() {
                    cx.notify();
                }
            }));
        // The pane owns its rows, so it owns their pencils too (#2826). These
        // were minted by the window from its own transcript, which meant a
        // split leaf drew every user row without an edit affordance: the
        // button existed, on a conversation the pane was not showing. Each
        // handler reports through the window, because the field's editor is
        // built from the window's shared history and a leaf cannot reach its
        // own entity from here.
        let pane_edit: HashMap<uuid::Uuid, transcript::ClickHandler> = self
            .transcript
            .rows
            .iter()
            .filter(|m| m.role == "user")
            .map(|m| {
                let (id, sequence) = (m.id, m.sequence);
                let window = edit_window.clone();
                let handler: transcript::ClickHandler = std::rc::Rc::new(
                    move |_ev: &gpui::ClickEvent, _window: &mut Window, cx: &mut App| {
                        let _ = window.update(cx, |this, cx| {
                            this.pane_edit_begin(session, id, sequence, cx);
                        });
                    },
                );
                (id, handler)
            })
            .collect();
        // The copy on an answer's hover (#2750). The pane's rows are not in
        // the window's transcript, so the content travels with the click and
        // the mark lands on the window, which owns one copied row at a time.
        let pane_copy: HashMap<uuid::Uuid, transcript::ClickHandler> = self
            .transcript
            .rows
            .iter()
            .filter(|m| m.role == "assistant")
            .map(|m| {
                let (id, content) = (m.id, m.content.clone());
                let window = edit_window.clone();
                let handler: transcript::ClickHandler = std::rc::Rc::new(
                    move |_ev: &gpui::ClickEvent, _window: &mut Window, cx: &mut App| {
                        let _ = window.update(cx, |this, cx| {
                            this.msg_copy_markdown(id, content.clone(), cx);
                        });
                    },
                );
                (id, handler)
            })
            .collect();
        // Every attachment tile in this leaf opens its own file (#2914). The
        // window mints these from its own transcript (#2395), so a split pane
        // drew each picture and file inert: the map stayed empty and
        // `transcript::view` found no handler for the path. The overlay lives
        // on the window, so the click reports through it, the same way the
        // pencils above do.
        let pane_attachments: HashMap<String, transcript::ClickHandler> =
            transcript::attachment_paths_with_live(&self.transcript, &self.live)
                .into_iter()
                .map(|key| {
                    let path = std::path::PathBuf::from(&key);
                    let window = edit_window.clone();
                    let handler: transcript::ClickHandler = std::rc::Rc::new(
                        move |_ev: &gpui::ClickEvent, _window: &mut Window, cx: &mut App| {
                            let _ = window.update(cx, |this, cx| {
                                this.open_preview(path.clone(), cx);
                            });
                        },
                    );
                    (key, handler)
                })
                .collect();
        // One right-press handler per row, on every role (#2827): an answer
        // can be replied to, reacted to, copied or forwarded just as the
        // reader's own message can.
        let message_press: HashMap<uuid::Uuid, transcript::PressHandler> = self
            .transcript
            .rows
            .iter()
            .map(|row| {
                let id = row.id;
                let row = row.clone();
                let window = edit_window.clone();
                let handler: transcript::PressHandler = std::rc::Rc::new(
                    move |ev: &MouseDownEvent, _window: &mut Window, cx: &mut App| {
                        cx.stop_propagation();
                        let _ = window.update(cx, |this, cx| {
                            this.msg_menu_open(row.clone(), Some(session), ev.position, cx);
                        });
                    },
                );
                (id, handler)
            })
            .collect();
        // A long message the reader typed opens in the reader from a split
        // leaf too (#3053). The overlay lives on the window, so the click
        // reports through it the way the tiles above do.
        let message_click: HashMap<uuid::Uuid, transcript::ClickHandler> = self
            .transcript
            .rows
            .iter()
            .filter(|row| {
                row.role == "user"
                    && opencrabs::ui_core::message_reader::opens_in_reader(&row.content)
            })
            .map(|row| {
                let id = row.id;
                let title = opencrabs::ui_core::message_reader::title(&row.content);
                let content = row.content.clone();
                let window = edit_window.clone();
                let handler: transcript::ClickHandler =
                    std::rc::Rc::new(move |ev: &ClickEvent, _window: &mut Window, cx: &mut App| {
                        // A drag is a copy gesture, not a request to open.
                        if let ClickEvent::Mouse(click) = ev
                            && (click.up.position - click.down.position).magnitude() > 2.0
                        {
                            return;
                        }
                        let _ = window.update(cx, |this, cx| {
                            this.open_message_preview(id, title.clone(), content.clone(), cx);
                        });
                    });
                (id, handler)
            })
            .collect();
        // Live entries report through the window too, but keep this leaf's
        // session and composer as their destination (#2925).
        let mut live_press: HashMap<transcript::LiveRow, transcript::PressHandler> = HashMap::new();
        // The leaf's own live rows carry the same pencil the window's do
        // (#2925): the field is built on the window, which owns the editor, and
        // the rewrite goes back out through this leaf.
        let mut live_edit: HashMap<transcript::LiveSlot, transcript::ClickHandler> = HashMap::new();
        for (target, row) in transcript::live_action_rows(&self.live, session) {
            if let transcript::LiveRow::User(slot) = target {
                let text = row.content.clone();
                let window = edit_window.clone();
                let edit: transcript::ClickHandler = std::rc::Rc::new(
                    move |_ev: &ClickEvent, _window: &mut Window, cx: &mut App| {
                        cx.stop_propagation();
                        let _ = window.update(cx, |this, cx| {
                            this.pane_edit_begin_live(session, slot, text.clone(), cx);
                        });
                    },
                );
                live_edit.insert(slot, edit);
            }
            let window = edit_window.clone();
            let handler: transcript::PressHandler = std::rc::Rc::new(
                move |ev: &MouseDownEvent, _window: &mut Window, cx: &mut App| {
                    cx.stop_propagation();
                    let _ = window.update(cx, |this, cx| {
                        this.live_menu_open(row.clone(), Some(session), ev.position, cx);
                    });
                },
            );
            live_press.insert(target, handler);
        }
        let dismiss_window = self.window.clone();
        let menu_dismiss: transcript::PressHandler = std::rc::Rc::new(
            move |_ev: &MouseDownEvent, _window: &mut Window, cx: &mut App| {
                let _ = dismiss_window.update(cx, |this, cx| {
                    let closed_menu = this.msg_menu.take().is_some();
                    let closed_picker = this.react_menu.take().is_some();
                    if closed_picker {
                        this.react_menu_at = None;
                    }
                    if closed_menu || closed_picker {
                        this.msg_menu_row = None;
                        this.msg_menu_leaf = None;
                        cx.notify();
                    }
                });
            },
        );
        // The open rewrite's field, with the two clicks that end it (#2826).
        // Confirm reads the field at click time and sends through the window,
        // which owns the send path that truncates and re-runs the turn.
        let edit_row = self.edit.as_ref().map(|open| {
            let confirm_window = self.window.clone();
            let cancel_window = self.window.clone();
            let confirm: transcript::ClickHandler = std::rc::Rc::new(
                move |_ev: &ClickEvent, _window: &mut Window, cx: &mut App| {
                    cx.stop_propagation();
                    let _ = confirm_window.update(cx, |this, cx| {
                        let text = this.pane_states.get(&session).and_then(|pane| {
                            pane.read(cx)
                                .edit
                                .as_ref()
                                .map(|open| open.editor.read(cx).draft().text)
                        });
                        if let Some(text) = text {
                            this.pane_edit_confirm(session, text, cx);
                        }
                    });
                },
            );
            let cancel: transcript::ClickHandler = std::rc::Rc::new(
                move |_ev: &ClickEvent, _window: &mut Window, cx: &mut App| {
                    cx.stop_propagation();
                    let _ = cancel_window.update(cx, |this, cx| {
                        this.pane_edit_cancel(session, cx);
                    });
                },
            );
            transcript::InlineEditView {
                id: open.target.id,
                editor: open.editor.clone(),
                confirm,
                cancel,
            }
        });
        // The window owns the one copied row (#2750), so the leaf asks it
        // rather than keeping a second mark of its own.
        let copied = match edit_window.upgrade() {
            Some(window) => window.read(cx).copied_row(),
            None => None,
        };
        // The pane's own conversation directory (#2846): a relative name in
        // its transcript resolves against the session, not the process cwd,
        // which a desktop launch never sets. The research directory follows
        // it (#3461), the same roots the chat's transcript resolves against.
        let own_dir = agent_bridge::bridge()
            .map(|b| b.service.get_working_directory_for_session(self.session));
        let crab_home = opencrabs::config::opencrabs_home();
        let click_roots = opencrabs::ui_core::links::click_roots(own_dir, &crab_home);
        self.copy_drag.set_roots(click_roots);
        // The column comes first now: it is what builds the rows that follow
        // the pane's last turn (#3139), and the transcript draws them under
        // that turn.
        let (chrome_col, trailing) = self.chrome(window, cx);
        let body = transcript::view(
            &self.transcript,
            &self.scroll,
            &self.live,
            // The pane's own flag (#2854). This was hardcoded `false`, so a
            // pane's live card never knew its turn was running.
            self.busy,
            self.width,
            f32::from(window.rem_size()),
            fold_handlers,
            transcript::ViewHooks {
                // This transcript is this machine's: its rows name local
                // paths, so a tile may decode them (#3320).
                remote: false,
                // The pane's own budget (#2854), not the window's.
                ctx_used: self.ctx_used,
                ctx_max: self.ctx_max,
                // The pane's own drag-to-copy (#2623): the gesture was dead in
                // every split because this was `default()`, which leaves
                // `drag: None`.
                drag: Some(self.copy_drag.clone()),
                wheel: Some(Rc::new(wheel)),
                middle_click: Some(middle_click),
                live_click: Some(live_click),
                older: Some(older_click),
                // Every tile in this leaf opens its own file (#2914).
                attachments: pane_attachments,
                // A pane draws the chips its rows carry (#2825). The toggle
                // is minted by the row menu, which every pane now opens.
                reactions: self.transcript.reactions.clone(),
                // The pencil on its own user rows (#2826).
                edit: pane_edit,
                // The copy on its own answer rows (#2750), and the window's
                // current mark so the check shows in the leaf that was
                // clicked.
                copy: pane_copy,
                copied,
                // A right press on any row of this leaf opens the same menu
                // the window's chat opens (#2827). The row travels with the
                // press, because the window's transcript does not hold this
                // leaf's messages and could not look an id up in it.
                message_press,
                // A long message opens in the reader from here as well (#3053).
                message_click,
                live_press,
                live_edit,
                // A left press anywhere in the leaf dismisses that menu, the
                // same rule the window's transcript applies (#2613).
                menu_dismiss: Some(menu_dismiss),
                // The rewrite's field, drawn in its own row (#2826).
                edit_row,
                // A leaf keeps its own bottom (#3027). The window's chat leaf
                // has its own follow, so reading it here judged a transcript
                // the reader was not looking at.
                following: self.follow.is_following(),
                // A clip being made for this leaf's conversation (#3092): the
                // window holds the set, and a split leaf answers a recording
                // the same way the chat does.
                voice_pending: match edit_window.upgrade() {
                    Some(owner) => owner.read(cx).voice_pending.contains(&self.session),
                    None => false,
                },
                // The offers and the live plan card, drawn under the pane's
                // last turn inside its own scroll (#3139).
                trailing,
                ..Default::default()
            },
        )
        .into_any_element();
        // The topic strip is built against the sessions the window holds, so
        // it is asked for here rather than handed over: a pane that only
        // redraws itself must not lose the strip the window built last frame
        // (#2686, #2687).
        let topics = owner.update(cx, |win, cx| win.pane_topics(session, cx));
        let chrome = chrome_col.into_any_element();
        // The frame fills a box of its own, and that box is what the cached
        // view path lays out (`pane_root`, #2805).
        pane_root()
            .child(leaf_box(LeafBox {
                session,
                title: SharedString::from(self.title.clone()),
                is_chat: false,
                focused,
                // A pane exists only on the live screen, so its frame is
                // always the interactive one.
                interactive: true,
                topics,
                chrome: Some(chrome),
                footer,
                body,
                landing,
                window: self.window.clone(),
            }))
            .into_any_element()
    }
}

/// The box one pane's frame fills, and the one style that describes it.
///
/// A cached view is laid out in two passes. `AnyView::request_layout` asks the
/// parent for a box built from this style alone, with no children, and
/// `prepaint` then lays the view's own root out as a ROOT at exactly that box
/// (`gpui-0.2.2/src/view.rs`, `element.layout_as_root(bounds.size, ..)`).
///
/// `flex_1` means nothing at a root: it grows inside a flex parent, and a root
/// has none. A leaf that asked for `flex_1` was therefore laid out at its
/// natural height, taller than the box the walk gave it, painted over the strips
/// under it and over the leaf beside it, with its transcript's overflow
/// container unbounded, which is why no scroll moved either. `size_full`
/// resolves against the box in both passes, so a leaf that draws and a leaf that
/// replays are the same size (#2805).
pub(crate) fn pane_root() -> Div {
    div().flex().flex_col().size_full().min_w_0().min_h_0()
}

/// The style [`pane_root`] draws with, handed to the cached view path so the box
/// the parent reserves and the box the view fills cannot drift (#2805).
pub(crate) fn pane_root_style() -> gpui::StyleRefinement {
    let mut root = pane_root();
    root.style().clone()
}

/// Everything one leaf's frame draws (#2612, #2683, #2687): the box the pane
/// sits in, the × that closes it, the topic strip under its name, the body
/// that takes the slack, the strips and the composer under that, its status
/// row, and the band a dragged pane would land on.
///
/// The window's own conversation and a split pane wear the same frame, so both
/// arrive here: a pane builds its own box in its render, and `panes_body`
/// builds the chat leaf's, because the chat's state is the window's own.
pub(crate) struct LeafBox {
    pub(crate) session: Uuid,
    pub(crate) title: SharedString,
    /// Whether this leaf is the window's own conversation, which is the leaf
    /// the keyboard falls back to when no pane owns it.
    pub(crate) is_chat: bool,
    pub(crate) focused: bool,
    pub(crate) interactive: bool,
    pub(crate) topics: Option<AnyElement>,
    pub(crate) chrome: Option<AnyElement>,
    pub(crate) footer: Vec<PaneFooterPart>,
    pub(crate) body: AnyElement,
    /// The half of this leaf a dragged pane would land on, when this leaf is
    /// the one under the pointer (#2683). The caller reads it from the window,
    /// because the window's own conversation is drawn while the window's state
    /// is already borrowed.
    pub(crate) landing: Option<DropHalf>,
    pub(crate) window: WeakEntity<Dashboard>,
}

/// Make `node` a pane's drop target (#2683): the half of it the pointer is
/// nearest picks the axis and the side while a pane drag is in flight, so the
/// band under it is the layout the release will produce, and the release moves
/// the dragged pane onto it. `tree` names the tree the move lands in, so a
/// paired crab's pane is the same target on its own tree (#3416), the way a
/// divider names its tree (#3407).
pub(crate) fn pane_drop_target(
    node: gpui::Stateful<Div>,
    session: Uuid,
    tree: SplitTree,
    window: WeakEntity<Dashboard>,
) -> gpui::Stateful<Div> {
    let hover_weak = window.clone();
    let drop_weak = window;
    node.on_drag_move::<PaneDrag>(move |ev, _window, cx| {
        let from = ev.drag(cx).session;
        let b = ev.bounds;
        let bounds = [
            f32::from(b.origin.x),
            f32::from(b.origin.y),
            f32::from(b.origin.x + b.size.width),
            f32::from(b.origin.y + b.size.height),
        ];
        let x = f32::from(ev.event.position.x);
        let y = f32::from(ev.event.position.y);
        // gpui delivers `on_drag_move` to EVERY pane while a drag is live,
        // hovered or not (the dispatch has no `is_hovered` gate, unlike
        // `on_mouse_move`), so each pane used to answer with its own bounds
        // and the last pane painted won: the band landed on a pane the
        // pointer was nowhere near, and its half described that pane's
        // nearest edge instead of the one under the pointer (#2759).
        let inside = x >= bounds[0] && x <= bounds[2] && y >= bounds[1] && y <= bounds[3];
        let _ = hover_weak.update(cx, |this, cx| {
            if inside {
                // A pane dropped on itself is not a move, so it never shows a
                // landing band of its own.
                let next = (from != session).then(|| (session, drop_half(bounds, x, y)));
                if this.pane_drop != next {
                    this.pane_drop = next;
                    cx.notify();
                }
            } else if this.pane_drop.is_some_and(|(target, _)| target == session) {
                // Clear only a band this pane owns, so a pane hearing the move
                // does not wipe the band the pane under the pointer set.
                this.pane_drop = None;
                cx.notify();
            }
        });
    })
    .on_drop::<PaneDrag>(move |drag, _window, cx| {
        let from = drag.session;
        let _ = drop_weak.update(cx, |this, cx| this.drop_pane(tree, from, session, cx));
    })
}

/// Draw one leaf's frame (#2612, #2624, #2683, #2687).
pub(crate) fn leaf_box(leaf: LeafBox) -> AnyElement {
    let LeafBox {
        session,
        title,
        is_chat,
        focused,
        interactive,
        topics,
        chrome,
        footer,
        body,
        landing,
        window,
    } = leaf;
    let close_weak = window.clone();
    let close = move |_ev: &ClickEvent, _window: &mut Window, cx: &mut App| {
        let _ = close_weak.update(cx, |this, cx| this.close_pane(session, cx));
    };
    // The name is the rail's door (#3290): the same set_rail_open the
    // session chip in the window footer uses, so both spellings of the
    // session open the same switcher.
    let rail_weak = window.clone();
    let open_sessions = move |_ev: &ClickEvent, _window: &mut Window, cx: &mut App| {
        let _ = rail_weak.update(cx, |this, cx| this.set_rail_open(true, cx));
    };
    // Clicking anywhere in a pane takes the keyboard, not only the dim
    // composer (#2610). The pane under the pointer is the pane the next
    // keystroke belongs to, and a click that only highlighted a row left the
    // caret where it was.
    let reach = window.clone();
    let take_keyboard = move |_ev: &MouseDownEvent, _window: &mut Window, cx: &mut App| {
        let next = if is_chat { None } else { Some(session) };
        let _ = reach.update(cx, |this, cx| {
            if this.pane_focus != next {
                this.pane_focus = next;
                // A click that takes the keyboard changes which pane the next
                // launch puts the caret on (#2675).
                this.persist_layout();
                this.refocus_screen();
                cx.notify();
            }
        });
    };
    let drop_window = window.clone();
    let mut node = div()
        .id(SharedString::from(format!("pane-{session}")))
        .relative()
        .flex()
        .flex_col()
        .flex_1()
        .min_w_0()
        .min_h_0()
        // The leaf that owns the keyboard wears the accent all the way round,
        // and the leaves that do not are drawn back so a split reads as one
        // live pane beside disabled ones (#2612). Same border width on both
        // states, so focus never shifts a row.
        //
        // The pane paints its own fill and clips its children: the chat body
        // used to paint a square box over the ring's corner arc, so the chat
        // colour showed where the ring should curve.
        //
        // The curve is the message bubbles' own, the same one the single-pane
        // session surface carries (#3110): a pane IS the session surface in a
        // split, so a rounder corner here would make a split and an unsplit
        // window disagree about how a conversation looks. It is also the clip,
        // which is why a scrolled row cannot paint over it.
        .bg(rgb(palette::current().bg))
        .rounded(px(transcript::MESSAGE_RADIUS))
        .border_1()
        .border_color(rgb(focus_ring_color(focused)))
        .overflow_hidden()
        .when(!focused, |d| d.opacity(UNFOCUSED_PANE_OPACITY))
        .when(interactive, |d| {
            // Capture, not bubble. A transcript row stops the press on its way
            // up (`cx.stop_propagation()` in the text-row handler), so a
            // bubble-phase listener never ran for a click on text, which is
            // most of a pane: the caret stayed on another leaf and ctrl+|
            // split that one while the window called the pane just clicked
            // focused (#2758).
            // Every pane is a drop target (#2683), the one a remote pane is
            // too (#3416): the release moves the local tree.
            pane_drop_target(
                d.capture_any_mouse_down(take_keyboard),
                session,
                SplitTree::Local,
                drop_window,
            )
        })
        .child(pane_header(
            SharedString::from(format!("pane-close-{session}")),
            title,
            focused,
            interactive,
            session,
            open_sessions,
            close,
        ))
        // The pane's topics sit inside its box, under its name (#2687): a
        // strip above the whole wall described the chat while the panes it
        // hung over held something else.
        .when_some(topics, |d, top| {
            d.child(div().flex().flex_none().min_w_0().child(top))
        })
        // The transcript takes the slack, the strips and the composer below it
        // keep their height (#2624). Without the wrapper the conversation's
        // own min height won the shrink and the plan strip was squeezed to
        // nothing in a short pane, while the composer survived because its
        // field has a min size: the plan card vanished exactly where the panes
        // got small.
        //
        // The wrapper carries the conversation's floor rather than `min_h_0`
        // (#2985). A zero floor threw away the min height the transcript asks
        // for, so a shortened pane lost its whole conversation, which painted
        // as the pane's background, before it gave up a single strip. The
        // listener is the only witness this state has ever had.
        //
        // The wrapper clips (#3117). The transcript asks for a floor, so in a
        // short pane it is taller than the room the chrome leaves it and its
        // rows paint down over the plan card and behind the composer: the
        // conversation was cut in half by the field instead of stopping above
        // it. The clip belongs on this box and not on the transcript, because
        // the transcript IS the scroller and a later `overflow_hidden` there
        // would replace the scroll (#3110). #3003 removed this one while a
        // different symptom was being chased; the rows under the composer are
        // what it was always for.
        .child(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w_0()
                .min_h(px(CONVERSATION_FLOOR))
                .overflow_hidden()
                .on_children_prepainted(move |bounds, _window, _cx| {
                    witness_conversation_height(
                        bounds.first().map(|bounds| f32::from(bounds.size.height)),
                    );
                })
                .child(body),
        );
    // The pane's own plan, queue and composer sit between its transcript and
    // its footer, where the window-level ones sit in an unsplit window
    // (#2530). The stack may shrink, and the strips inside it are the rows
    // that give the room: they share a box that clips what does not fit, so
    // the composer keeps its height and nothing is painted past the pane's
    // bottom edge (#2980). Pinning the whole stack at `flex_none` is what
    // overflowed the pane onto its footer; making it shrinkable with nothing
    // to absorb the squeeze is what used to lose its top rows first.
    if let Some(chrome) = chrome {
        node = node.child(
            div()
                .flex()
                .flex_col()
                .flex_shrink()
                .min_h_0()
                .min_w_0()
                // The conversation clears the cards under it by one step
                // (#3119). The unsplit session keeps this gap on its own
                // column; a pane's frame had none at all, so the last row of
                // the transcript ended flush against the plan card, and the
                // card's edge cut it in half. The same 8 the transcript gives
                // between two of its rows, spent here so the cards stay whole
                // and the conversation stops above them.
                .pt_2()
                .overflow_hidden()
                .child(chrome),
        );
    }
    node.child(pane_footer(
        SharedString::from(format!("pane-footer-{session}")),
        session,
        footer,
        focused,
        window.clone(),
    ))
    // Painted last, so the landing band covers the pane's own rows instead of
    // hiding under its transcript (#2683).
    .when_some(landing, |d, half| d.child(drop_indicator(half)))
    .into_any_element()
}
