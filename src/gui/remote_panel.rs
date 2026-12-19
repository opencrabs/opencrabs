//! The panel for a remote crab: its session's transcript, plus the
//! chrome a remote needs and a local chat does not (a banner naming the crab,
//! and a composer that sends to it).
//!
//! The body is `transcript::view`, the same function the window's own chat
//! draws with. That is the whole point. Daniel read a remote session and saw a
//! different product, because the first version of this module painted
//! `content` raw, and the second hand-rolled its own markdown on top. A remote
//! answer has to read exactly like a local one: same turn cards, same fold
//! header, same thinking block, same table layout, same code fences. Two
//! painters of the same data drift the moment either one changes, and the drift
//! is invisible until someone puts both side by side.
//!
//! What this module owns, then, is the chrome. The conversion of a wire row
//! into a `Message` is `ui_core::crab_source`'s, shared with every other
//! reader of a remote crab. Everything else is the transcript's: what counts
//! as a row, how reasoning folds, how a 40 KB answer is capped, which anchors
//! exist. Re-deciding any of that here is how the two views started
//! disagreeing.

use std::collections::HashMap;

use gpui::{
    AnyElement, App, ClickEvent, IntoElement, ScrollHandle, SharedString, Window, div, prelude::*,
    px, rems, rgb,
};

use crate::instances::Health;
use crate::palette;
use crate::pane_chrome::pane_grip;
use crate::topic_tabs;
use crate::transcript;
use opencrabs::db::models::Message;

/// Build the transcript state a remote session paints with.
///
/// The rows arrive already converted (`ui_core::crab_source` turns the wire
/// rows into `Message`s, once, for every caller) and are never filtered here.
/// `turns_with_origins` and `row_blocks` already decide what is conversation:
/// a `[SYSTEM: ...]` seed is not, a `[CONTEXT COMPACTION` marker is not, and
/// reasoning folds into a `Thinking` block instead of leaking into the answer.
/// Letting the transcript apply those rules is the only way a remote panel
/// stays identical to the local one when those rules change.
///
/// Called once per fetch, not per paint: the turn split and the row walk cost
/// real work on a 216 KB session, and a paint must not redo it.
///
/// `reactions` are the chips the host's rows carry (#3367), keyed by the ids
/// `ui_core::crab_source` gave the rows, so they draw under the right ones.
pub(crate) fn state_for(
    session: uuid::Uuid,
    rows: Vec<Message>,
    reactions: HashMap<uuid::Uuid, Vec<(String, usize)>>,
) -> transcript::TranscriptState {
    let session = Some(session);
    let total = rows.len() as i64;
    // The card's footer comes from the rows themselves: `TurnMetrics::from_row`
    // reads `input_tokens`, `ctx_window`, `tokens_per_sec` and `tool_calls` off
    // the turn's settled row, which is the same road a local card takes. This
    // map is only the fallback for a turn whose row lost those columns, and a
    // remote window has nothing to put there that the host did not already put
    // on the row.
    //
    // Origins are different: they are stamped onto rows by a turn that settled
    // in *this* database, and this window has never seen these turns settle. An
    // empty map is the honest answer; the transcript already draws a turn
    // without an origin chip.
    let metrics: HashMap<String, transcript::TurnMetrics> = HashMap::new();
    let origins: HashMap<uuid::Uuid, String> = HashMap::new();
    let (hidden, turns) = transcript::turns_with_origins(&rows, total, &metrics, &origins);
    transcript::TranscriptState {
        session,
        hidden,
        turns,
        rows,
        reactions,
        ..Default::default()
    }
}

/// Install a fresh tail read into the state on screen, keeping the reader's
/// folds (#3381).
///
/// The local chat installs new rows and turns and leaves `expanded`, `details`,
/// the live card's fold and the older window alone (`install_loaded`). The
/// remote panel used to replace the whole state, and a turn the far side is
/// running is re-read every other follow tick, so a card the reader opened
/// snapped shut before its tool rows could be read.
pub(crate) fn install(
    state: &mut transcript::TranscriptState,
    mut fresh: transcript::TranscriptState,
) {
    fresh.expanded = std::mem::take(&mut state.expanded);
    fresh.details = std::mem::take(&mut state.details);
    fresh.live_expanded = state.live_expanded;
    fresh.older_loaded = state.older_loaded;
    *state = fresh;
}

/// The prompt size the remote gauge prints (#3381): the host's own reading of
/// the context the model last saw, the number the local gauge prints.
///
/// While a turn runs that is the `TokenCount` the host's stream just carried;
/// once it settled, the `input_tokens` its newest answer was stamped with, the
/// same column the settled card's footer reads (`TurnMetrics::from_row`). It is
/// never `session/facts`' `tokenCount`: that is the session's cumulative spend,
/// and it read `396K/200K 198%` beside a card that said `33K`.
pub(crate) fn ctx_used(rows: &[Message], live: Option<u32>) -> Option<u32> {
    live.or_else(|| {
        rows.iter()
            .rev()
            .find(|m| m.role == "assistant")
            .and_then(|m| m.input_tokens)
            .and_then(|t| u32::try_from(t).ok())
            .filter(|t| *t > 0)
    })
}

/// The chrome around a remote transcript.
///
/// Deliberately holds no transcript state: `TranscriptState` is not `Clone`, and
/// cloning 216 KB of rows on every paint to hand the painter its own copy would
/// be a worse bug than the one being fixed. The state travels beside the frame.
#[derive(Default)]
pub(crate) struct RemotePanelFrame {
    /// The crab's label, as the owner typed it.
    pub(crate) label: SharedString,
    pub(crate) url: SharedString,
    pub(crate) health: Option<Health>,
    /// The session being read, when one was opened.
    pub(crate) session_title: Option<SharedString>,
    /// Whether the state holds anything to draw. `turns` alone is not enough: a
    /// session whose rows are all seeds has turns and nothing to read.
    pub(crate) has_rows: bool,
    /// Why there is nothing to read, when there is nothing to read.
    pub(crate) notice: Option<SharedString>,
    /// A send is in flight; the composer says so and refuses a second.
    pub(crate) sending: bool,
    /// The far side is still working on the last send. A2A cannot stream, so
    /// this is the only sign of life between the send and the answer: without
    /// it the panel looked dead for however long the other crab took.
    pub(crate) running: bool,
    /// The live card has something to draw: the far side's turn is reaching
    /// this window through its event stream (#3250), or the question just
    /// sent is echoed until its row lands.
    pub(crate) live: bool,
    /// Whether this transcript is keeping its own bottom. The painter reads it
    /// for two things: the offset correction that keeps the newest row from
    /// being cut by the box's edge, and nothing else. It was hardcoded to
    /// `false` for a remote, which is exactly why a remote answer landed below
    /// the fold and stayed there: the panel had no auto-scroll because the
    /// transcript had been told it was not following anything.
    pub(crate) following: bool,
    /// The row whose copy just landed, so its icon shows the check and then
    /// loses it. This is the window's own mark, which is what makes a remote
    /// answer acknowledge a copy exactly as a local one does.
    pub(crate) copied: Option<uuid::Uuid>,
    /// The context window the crab's model was built for (#3313), and how much
    /// of it the session has used. The gauge used to say zero because the panel
    /// hardcoded it; both numbers are the crab's own. `ctx_used` is the prompt
    /// size `remote_panel::ctx_used` reads, never the session's cumulative spend (#3381).
    pub(crate) ctx_max: u32,
    pub(crate) ctx_used: Option<u32>,
    /// The crab is reading the answer aloud right now (#3322). The card says
    /// it, because a spoken question that got a text answer is a thing the
    /// reader has to be able to explain to themselves.
    pub(crate) speaking: bool,
    /// The panel is one pane of a remote split (#3402): the banner's button
    /// closes this pane instead of leaving the crab.
    pub(crate) closes_pane: bool,
    /// The pane of a remote split this panel draws, whose banner is its grip
    /// (#3416): pressing the banner and moving picks the pane up, the way the
    /// local header does. `None` for the single view, which has nowhere to go.
    pub(crate) grip: Option<uuid::Uuid>,
}

impl RemotePanelFrame {
    /// Whether the header asks the reader to pick a session (#3380): only
    /// when none is open and the body is not already saying why it is empty.
    /// Gating on rows told a reader inside a fresh, empty topic to choose the
    /// session they were already in.
    pub(crate) fn asks_for_a_pick(&self) -> bool {
        self.session_title.is_none() && self.notice.is_none()
    }
}

/// The row actions a paired crab's rows carry (#3367): the chat's message
/// menu, the reaction chips and their toggles, and the pencil. Minted by the
/// window, which owns the menu and the switch the writes go through; every one
/// of them is the chat's own handler, aimed at the crab the row lives on.
#[derive(Default)]
pub(crate) struct RowActions {
    /// A right press per stored row opens the chat's message menu.
    pub(crate) press: HashMap<uuid::Uuid, transcript::PressHandler>,
    /// A left press on the transcript closes that menu.
    pub(crate) menu_dismiss: Option<transcript::PressHandler>,
    /// The chips the host's rows carry, and the toggle behind each.
    pub(crate) reactions: HashMap<uuid::Uuid, Vec<(String, usize)>>,
    pub(crate) reaction_click: HashMap<(uuid::Uuid, String), transcript::ClickHandler>,
    /// The chat's pencil on every stored row the reader wrote, and the open
    /// rewrite drawn in its row.
    pub(crate) edit: HashMap<uuid::Uuid, transcript::ClickHandler>,
    pub(crate) edit_row: Option<transcript::InlineEditView>,
    /// Select mode on this pane (#3412): the picked rows, `None` when the
    /// mode is off or runs elsewhere, and the chat's toggle on every row.
    pub(crate) selection: Option<std::collections::HashSet<uuid::Uuid>>,
    pub(crate) click: HashMap<uuid::Uuid, transcript::ClickHandler>,
}

impl RowActions {
    /// Put the actions on the hooks the transcript draws with.
    fn install(self, hooks: &mut transcript::ViewHooks) {
        hooks.message_press = self.press;
        hooks.menu_dismiss = self.menu_dismiss;
        hooks.reactions = self.reactions;
        hooks.reaction_click = self.reaction_click;
        hooks.edit = self.edit;
        hooks.edit_row = self.edit_row;
        hooks.selection = self.selection;
        hooks.message_click = self.click;
    }
}

/// The hooks every remote transcript starts from.
///
/// What is decided here is what is true of any remote row: it names paths on
/// another machine (`remote: true`), its copy and the live card's fold (#3381)
/// act on this screen only, and the follow, the gauge and the trailing rows
/// are the pane's. Copy needs nothing from the row but its text, which the
/// window already holds: `msg_copy_markdown` copies the string it is handed and
/// never reads SQLite, so it is safe on a message this database has never seen.
/// The row actions that write (the menu, the chips, the pencil) are the chat's
/// own, installed on top by [`RowActions`] (#3367).
#[allow(clippy::too_many_arguments)]
fn read_only_hooks(
    copy: HashMap<uuid::Uuid, transcript::ClickHandler>,
    copied: Option<uuid::Uuid>,
    following: bool,
    ctx_max: u32,
    ctx_used: Option<u32>,
    speaking: bool,
    trailing: Vec<AnyElement>,
    live_click: Option<transcript::ClickHandler>,
) -> transcript::ViewHooks {
    transcript::ViewHooks {
        attachments: HashMap::new(),
        drag: None,
        wheel: None,
        middle_click: None,
        message_click: HashMap::new(),
        message_press: HashMap::new(),
        selection: None,
        menu_dismiss: None,
        ctx_used,
        ctx_max,
        // The live card's fold, the local card's own (#3381). `None` drew a
        // chevron that did nothing, so the tool rows a running remote turn had
        // already reported never opened. Folding changes nothing on the crab.
        live_click,
        live_press: HashMap::new(),
        live_edit: HashMap::new(),
        older: None,
        reactions: HashMap::new(),
        reaction_click: HashMap::new(),
        edit: HashMap::new(),
        copy,
        copied,
        edit_row: None,
        // #3322: was hardcoded off, which is why a take sent to a paired crab
        // never showed the card that says its answer is being spoken.
        voice_pending: speaking,
        // The reader's place on the transcript's own rule (#2685). A remote
        // follows its bottom exactly like a local one: the answer to a send
        // lands at the end of the conversation, which is where the reader is
        // looking. Claiming `false` here left every remote answer below the
        // fold, and the panel read as one that had stopped updating.
        following,
        // The rows that ride under the last turn, built by the composer
        // chrome the chat uses (#3365): the crab's live plan card scrolls with
        // its conversation exactly as a local one does. It used to be an
        // empty list, so the plan the host was working through was fetched
        // and never drawn.
        trailing,
        // These rows name files on the crab's disk, so their tiles may not
        // decode this machine's copy of that path and their links may not
        // resolve against it (#3320).
        remote: true,
    }
}

/// Draw the banner, the transcript body and the remote composer.
///
/// `body` is the session's state and its scroll, or `None` when no session is
/// open. It is an `Option` rather than an empty state because `TranscriptState`
/// is not `Clone`: handing the painter a borrowed pair keeps a 200 KB session
/// out of the per-paint copy path.
///
/// `handlers` are the fold clicks, minted by the window because only its own
/// `cx` can build one. Without them the turn cards draw folded and refuse to
/// open, which is the one interaction a remote reader actually needs on a
/// 40-row session.
#[allow(clippy::too_many_arguments)]
pub(crate) fn view(
    frame: &RemotePanelFrame,
    body: Option<(
        &transcript::TranscriptState,
        &ScrollHandle,
        &transcript::LiveTurn,
    )>,
    measure: f32,
    rem_size: f32,
    handlers: HashMap<String, transcript::ClickHandler>,
    // The live card's own click, minted by the window for the same reason the
    // folds are (#3381).
    live_click: Option<transcript::ClickHandler>,
    // One copy handler per answer row, minted by the window because the
    // clipboard and the "copied" tick live there. Empty would mean the reader
    // can read a remote answer but not take it, which is half the interaction
    // a local answer offers (#2750).
    copy: HashMap<uuid::Uuid, transcript::ClickHandler>,
    // The chat's row menu and reaction chips, aimed at the crab (#3367).
    rows: RowActions,
    // The chat's own editor, the same entity the local composer draws (#3133).
    // Not a copy of its text, not a second field with a painted caret: one
    // editor, so typing, editing chords, history, the emoji list and Enter
    // behave identically here and in the chat, because it *is* the same code.
    editor: gpui::Entity<crate::editor::Editor>,
    on_send: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    on_remove: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    // The way home from a remote split (#3496): leaving the crab must not
    // require closing every pane first. Only drawn in a split; outside one
    // `on_remove` already leaves the crab.
    on_home: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    // Stop the turn the far side is running (#3250): `tasks/cancel` on the
    // task this panel follows.
    on_stop: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    // The card a tool waiting on a yes is answered on (#3251), drawn above
    // the composer. `None` when nothing waits.
    approval: Option<AnyElement>,
    // The messages typed while the crab works (#3365), the strip the local
    // composer draws over its field. `None` when nothing waits.
    queue: Option<AnyElement>,
    // The composer chrome the chat draws (#3365), built by
    // `composer_chrome` so the two surfaces cannot drift: the slash or emoji
    // list hanging over the field, the identity row under it (session,
    // model, directory, branch, each a door that acts on the crab on
    // screen), and the rows that scroll under the last turn.
    popup: Option<AnyElement>,
    identity: AnyElement,
    trailing: Vec<AnyElement>,
    // The chat's topic strip for the host family this session belongs to
    // (#3408), built by the window through the chat's own `topic_tabs` and
    // `topic_strip`, and the edge it is saved on. `None` when the session
    // carries no topics. This module only places it.
    topics: Option<(topic_tabs::Edge, AnyElement)>,
    // The chat's forward picker or selection bar (#3412), built by the window
    // through `forward_picker` and `select_bar`. `Some` stands where the
    // composer card stands, the chat's own swap (#2924).
    standin: Option<AnyElement>,
) -> AnyElement {
    let p = palette::current();
    let dot = match frame.health {
        Some(Health::Up { .. }) => p.green,
        Some(Health::Down { .. }) => p.red,
        _ => p.text_faint,
    };

    // The pane's title rides the drag ghost when the banner is a grip.
    let grip_title = frame
        .session_title
        .clone()
        .unwrap_or_else(|| frame.label.clone());
    let banner = div()
        // Stateful, because `on_drag` is only offered on an element with an
        // id; unique per pane, since each pane sits under its own id.
        .id("remote-banner")
        .when_some(frame.grip, |d, session| pane_grip(d, session, grip_title))
        .flex()
        .flex_row()
        .items_center()
        .gap_2()
        .w_full()
        .px_4()
        .py_2()
        .border_b_1()
        .border_color(rgb(p.track))
        .child(
            div()
                .flex_none()
                .w(rems(0.375))
                .h(rems(0.375))
                .rounded_full()
                .bg(rgb(dot)),
        )
        .child(
            div()
                .flex_none()
                .text_size(rems(0.75))
                .text_color(rgb(p.text_normal))
                .child(frame.label.clone()),
        )
        .child(
            div()
                .flex_none()
                .text_size(rems(0.6875))
                .text_color(rgb(p.text_faint))
                .child(frame.url.clone()),
        )
        // The title takes what the label and the address leave, and truncates
        // there, the local header's rule (#3372). With `min_w_0` alone the
        // spacer below won the free width, the title shrank to nothing and
        // drew one glyph per line.
        .when_some(frame.session_title.clone(), |d, title| {
            d.child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(rems(0.6875))
                    .text_color(rgb(p.text_muted))
                    .child(SharedString::from(format!("· {title}"))),
            )
        })
        .when(frame.asks_for_a_pick(), |d| {
            d.child(
                div()
                    .text_size(rems(0.6875))
                    .text_color(rgb(p.text_faint))
                    .child(SharedString::from("· pick a session on the rail")),
            )
        })
        // Only stands in when no title takes the free width: two `flex_1`
        // children would split it, and the title would truncate early.
        .when(frame.session_title.is_none(), |d| d.child(div().flex_1()))
        // A split keeps its way home (#3496): the only other button closes a
        // pane, so a 3-pane split hid `disconnect` behind closing every pane.
        .when(frame.closes_pane, |d| {
            d.child(
                div()
                    .id("remote-home")
                    .flex_none()
                    .px_2()
                    .py_1()
                    .rounded_md()
                    .cursor_pointer()
                    .text_size(rems(0.6875))
                    .text_color(rgb(p.text_faint))
                    .hover(|d| d.text_color(rgb(p.green)))
                    .on_click(on_home)
                    .child(SharedString::from("this crab")),
            )
        })
        // "desligar" closes the view; it does not touch the store. Forgetting a
        // crab is its badge's right-click menu, because that costs the pairing
        // and a fresh code is a round trip to the other machine.
        .child(
            div()
                .id("remote-disconnect")
                .flex_none()
                .px_2()
                .py_1()
                .rounded_md()
                .cursor_pointer()
                .text_size(rems(0.6875))
                .text_color(rgb(p.text_faint))
                .hover(|d| d.text_color(rgb(p.red)))
                .on_click(on_remove)
                .child(SharedString::from(if frame.closes_pane {
                    "close pane"
                } else {
                    "disconnect"
                })),
        );

    // The body is the window's own transcript painter, with the chat's own
    // row actions installed on it (#3367), not a second renderer.
    // The live card is the window's own too: the far side's turn reaches it
    // through the event stream and is folded by the same `fold_live` a local
    // turn goes through, so a remote turn reasons on screen the way a local
    // one does instead of arriving in one burst at the end.
    let body: AnyElement = match body.filter(|_| frame.has_rows || frame.live) {
        Some((state, scroll, live)) => {
            let mut hooks = read_only_hooks(
                copy,
                frame.copied,
                frame.following,
                frame.ctx_max,
                frame.ctx_used,
                frame.speaking,
                trailing,
                live_click,
            );
            rows.install(&mut hooks);
            transcript::view(
                state,
                scroll,
                live,
                frame.running,
                measure,
                rem_size,
                handlers,
                hooks,
            )
            .into_any_element()
        }
        None => {
            let mut col = div().flex().flex_col().gap_2().px_4().py_3();
            if let Some(notice) = &frame.notice {
                col = col.child(
                    div()
                        .text_size(rems(0.75))
                        .text_color(rgb(p.warn))
                        .child(notice.clone()),
                );
            }
            col.into_any_element()
        }
    };

    // The composer closes the panel the way the local one closes the chat:
    // the same shell (glass fill, hairline border, the messages' radius, a
    // one pixel divider above the hints) around the same field. A remote that
    // drew a plain box with a green button read as another product, which is
    // what the owner called out (#3133).
    //
    // The field is the editor's, measurements included: it pads itself to the
    // conversation's column and holds the 44 px floor, so there is nothing left
    // for this module to draw. Everything the hand-built field re-decided here
    // (the spans, the caret, the blink it had no clock for, the placeholder,
    // the selection highlight) is already the editor's, and re-deciding it is
    // how the two composers drifted apart in the first place.
    let field = editor.into_any_element();

    // The footer is the chat's identity row (#3365) with the remote's own two
    // controls on its right: stop, while the far side works, and send. The
    // left half used to be a fixed line of key advice, so the owner lost the
    // session, the model and the directory the moment he switched crabs,
    // while a local chat names all three under its field.
    let footer = div()
        .flex()
        .flex_row()
        .items_center()
        .gap_2()
        .w_full()
        // The identity row pads its own left edge onto the card's column, so
        // only the controls on the right need the card's step.
        .pr_3()
        .child(div().flex_1().min_w_0().child(identity))
        .when(frame.running, |d| {
            d.child(
                div()
                    .id("remote-stop")
                    .flex_none()
                    .px_2()
                    .rounded_md()
                    .cursor_pointer()
                    .text_size(rems(0.625))
                    .text_color(rgb(p.text_faint))
                    .hover(|d| d.text_color(rgb(p.red)))
                    .child(SharedString::from("parar"))
                    .on_click(on_stop),
            )
        })
        .child(
            div()
                .id("remote-send")
                .flex_none()
                .px_2()
                .rounded_md()
                .when(frame.sending, |d| d.opacity(0.5))
                .when(!frame.sending, |d| d.cursor_pointer())
                .text_size(rems(0.625))
                .text_color(rgb(p.accent))
                .hover(|d| d.bg(rgb(p.panel_hi)))
                .child(SharedString::from(if frame.sending {
                    "sending…"
                } else {
                    "send"
                }))
                .on_click(on_send),
        );

    // No `w_full` here: the panel is a column, so the card stretches to it and
    // the side margins inset it instead of pushing it past the edge.
    // The forward picker and the selection bar stand in for the card while
    // either is up (#3412), the chat's own swap (#2924): the field has nothing
    // to say while a destination or a set of rows is being chosen.
    let composer: AnyElement = match standin {
        Some(view) => div()
            .flex_none()
            .min_w_0()
            .mx_2()
            .mt_1()
            .mb_2()
            .child(view)
            .into_any_element(),
        None => div()
            .flex()
            .flex_col()
            .flex_none()
            .min_w_0()
            // The chat's own step, not a wider one: `session_row` spends half a rem
            // of the gutter on each side of the local card, and the transcript
            // hands its rows `measure - rem`. A rem of margin here put this card a
            // half rem inside the bubbles above it and made the panel read as a
            // narrower column than the conversation it holds (#3133).
            .mx_2()
            .mt_1()
            .mb_2()
            .bg(opencrabs::ui_core::card::glass_fill(p.panel))
            .border_1()
            .border_color(rgb(p.panel_hi))
            .rounded(px(transcript::MESSAGE_RADIUS))
            .overflow_hidden()
            .child(field)
            .child(div().w_full().h(px(1.)).bg(rgb(p.panel_hi)))
            .child(footer)
            .into_any_element(),
    };

    // A send's answer has to be readable whatever the body holds. It used to
    // live only in the empty-body branch, so a reply that landed in a session
    // with messages was written nowhere the owner could see it, which is the
    // other half of "could not send the message" (#3133).
    let notice = frame
        .notice
        .clone()
        .filter(|_| frame.has_rows)
        .map(|notice| {
            div()
                .mx_2()
                .mt_1()
                .px_2()
                .py_1()
                .rounded_md()
                .bg(rgb(p.panel_hi))
                .text_size(rems(0.6875))
                .text_color(rgb(p.warn))
                .child(notice)
        });

    // The strip takes the side it was saved on, the chat's placement
    // (#2402, #3408): above the transcript, immediately above the field, or
    // beside the conversation under the banner that names the crab.
    let (mut top, mut bottom, mut side) = (None, None, None);
    match topics {
        Some((topic_tabs::Edge::Top, strip)) => top = Some(strip),
        Some((topic_tabs::Edge::Bottom, strip)) => bottom = Some(strip),
        Some((edge, strip)) => side = Some((edge, strip)),
        None => {}
    }

    let conversation = div()
        .flex()
        .flex_col()
        .flex_1()
        .min_w_0()
        .min_h_0()
        .children(top)
        .child(div().flex().flex_col().flex_1().min_h_0().child(body))
        .children(notice)
        .children(approval)
        // The queue sits over the card the way it sits over the chat's.
        .children(queue.map(|strip| div().mx_2().child(strip)))
        // The bottom row sits right above the field, where the chat puts it.
        .children(bottom)
        // The list sits directly above the card, where the chat puts it, with
        // the card's own side step so its edges line up with the field's.
        .children(popup.map(|list| div().mx_2().child(list)))
        .child(composer);

    let below_banner: AnyElement = match side {
        Some((edge, strip)) => {
            let row = div().flex().flex_row().flex_1().min_w_0().min_h_0();
            if edge == topic_tabs::Edge::Left {
                row.child(strip).child(conversation).into_any_element()
            } else {
                row.child(conversation).child(strip).into_any_element()
            }
        }
        None => conversation.into_any_element(),
    };

    div()
        .flex()
        .flex_col()
        .flex_1()
        .min_w_0()
        .min_h_0()
        .h_full()
        // The chat's ground, the same call it makes (#3112): the local surface
        // is `surface_fill(bg)`, a three-step lift off the window, and this
        // panel was painting straight onto the window's own fill. Two surfaces
        // a few points apart read as two different products side by side, which
        // is what the owner saw when he said the look was not the same (#3133).
        .bg(rgb(transcript::surface_fill(p.bg)))
        .overflow_hidden()
        .child(banner)
        .child(below_banner)
        .into_any_element()
}
