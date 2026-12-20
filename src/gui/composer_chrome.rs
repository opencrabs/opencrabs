//! The chrome that rides with the composer, drawn once for every surface that
//! has one (#3365).
//!
//! The field itself was already shared: the unsplit chat, a split leaf and a
//! paired crab's panel all draw an `Editor` (#3133). What was not shared is
//! everything around it. The slash list, the emoji list and the identity row
//! under the field were built inline by the chat, copied by the split leaf, and
//! never drawn at all for a remote crab, so a remote read as a poorer product
//! next to a local one. Owning them here means a feature added to the composer
//! lands on all three surfaces, instead of on whichever one the author looked at.

use super::*;
use crate::composer_view::{command_popup_view, emoji_popup_view, queue_strip};
use crate::status::{FooterPartKind, footer_parts};

/// The messages waiting over a composer, with the click that unfolds them.
/// `None` when nothing waits.
///
/// Every composer that queues draws its strip through here: the chat, a split
/// pane and a paired crab's panel (#3365). The strip and its fold used to be
/// written out at each of them, and the remote panel had neither, so a message
/// typed while the crab worked had nowhere to wait. `toggle` flips the fold;
/// it only runs on a list long enough to fold, so a two-message strip does not
/// react to a stray tap (#2629). `contain` keeps every press on the strip: a
/// split pane passes it so the press does not also hand its leaf the keyboard,
/// while the chat lets it reach the window, which closes an open menu.
pub(crate) fn queue_card(
    queued: &[agent_bridge::PendingMessage],
    expanded: bool,
    id: impl Into<gpui::ElementId>,
    contain: bool,
    toggle: impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static,
) -> Option<AnyElement> {
    if queued.is_empty() {
        return None;
    }
    let folds = queued.len() > 2;
    Some(
        queue_strip(queued, expanded)
            .id(id)
            .on_mouse_down(
                MouseButton::Left,
                move |ev: &MouseDownEvent, window: &mut Window, cx: &mut App| {
                    if contain {
                        cx.stop_propagation();
                    }
                    if folds {
                        toggle(ev, window, cx);
                    }
                },
            )
            .into_any_element(),
    )
}

/// What a send carries once its turn may start: everything that waited,
/// oldest first, then the words just typed, joined the way the local flush
/// joins a queue (`PendingMessage::join`). A paired crab's send goes out
/// through this, so the words queued while the crab worked are never left
/// behind by the next send (#3365).
pub(crate) fn queued_then(waiting: Vec<agent_bridge::PendingMessage>, text: String) -> String {
    let mut msgs = waiting;
    msgs.push(agent_bridge::PendingMessage::plain(text));
    agent_bridge::PendingMessage::join(&msgs).map_or_else(String::new, |joined| joined.context_text)
}

/// The list hanging over the field: slash commands while a name is being
/// spelled, emoji while a `:query` is. `None` when neither is open, or when
/// a topic name is being typed (that prompt owns the keyboard, #2398).
///
/// Returns the list un-wrapped: the chat gives it the conversation's measure,
/// a split leaf stacks it in the pane's own column, and a remote panel puts it
/// above its card. Where it sits is the caller's; what it lists is this one's.
pub(crate) fn popup(editor: &editor::Editor, topic_idle: bool) -> Option<AnyElement> {
    if !topic_idle {
        return None;
    }
    if let Some((names, selected)) = editor.command_popup() {
        return Some(command_popup_view(&names, selected).into_any_element());
    }
    let (items, selected) = editor.emoji_popup()?;
    Some(emoji_popup_view(&items, selected).into_any_element())
}

/// The model a paired crab's footer names: the host's own, as it reported it,
/// or `-` when it reported none (#3373).
///
/// Takes the facts and nothing else on purpose: a remote chrome source that
/// can reach the local bridge will, sooner or later, fall back to it, and a
/// host that answers no model must never be shown as running ours.
pub(crate) fn remote_chrome_model(
    facts: Option<&opencrabs::remote::instance_client::RemoteFacts>,
) -> String {
    facts
        .and_then(|facts| facts.model.as_deref())
        .map(str::trim)
        .filter(|model| !model.is_empty())
        .map_or_else(|| "-".to_string(), str::to_string)
}

/// The provider/model pair a paired crab's `/models` header names: the host's
/// own, or `-` for each half it did not report (#3366 follow-up). Same rule as
/// [`remote_chrome_model`]: facts in, nothing local reachable.
pub(crate) fn remote_models_pair(
    facts: Option<&opencrabs::remote::instance_client::RemoteFacts>,
) -> String {
    let half = |v: Option<&String>| {
        v.map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .map_or_else(|| "-".to_string(), str::to_string)
    };
    let provider = half(facts.and_then(|f| f.provider.as_ref()));
    let model = half(facts.and_then(|f| f.model.as_ref()));
    format!("{provider} / {model}")
}

/// The place a paired crab's footer names: the host's directory and branch,
/// or `-` for each it did not report (#3373).
///
/// Same rule as the model: facts in, nothing local reachable. A host that has
/// not sent its facts yet is shown as unknown, never as working in this
/// machine's directory.
pub(crate) fn remote_chrome_place(
    facts: Option<&opencrabs::remote::instance_client::RemoteFacts>,
) -> (String, String) {
    let dash = || "-".to_string();
    let Some(facts) = facts else {
        return (dash(), dash());
    };
    let dir = facts.working_directory.trim();
    if dir.is_empty() {
        return (dash(), dash());
    }
    let branch = facts
        .branch
        .as_deref()
        .map(str::trim)
        .filter(|branch| !branch.is_empty())
        .map_or_else(dash, str::to_string);
    (crate::status::tilde_path(std::path::Path::new(dir)), branch)
}

impl Dashboard {
    /// The identity row under the field: session, provider/model, directory
    /// and branch on the left, the Seeker pill on the right.
    ///
    /// Every input already follows the crab on screen: the model and the place
    /// read a paired crab's facts (#3313), the model chip switches on that crab
    /// (#3311) and the directory chip applies there (#3312). The row was built
    /// inline in the chat's arm, so a remote panel, which replaces that column,
    /// never drew it, and the owner lost session, model and place the moment
    /// he switched crabs (#3365).
    pub(crate) fn identity_footer(&mut self, cx: &mut Context<Self>) -> AnyElement {
        // Identity left, the one key hint right. The ctx
        // budget used to sit at the right edge too, and it was
        // the same number the tool block's own footer already
        // carries: read twice, on every turn (#2631).
        // Who is answering, from where and on what branch: the
        // same fields the TUI's footer carries. Session,
        // model and place all read from the left edge; the
        // Seeker pill takes the right (#3143).
        // The open conversation's own pick, not the window's
        // bootstrap provider: a pick pins the model per
        // session, so the global slot never moves and this row
        // kept naming the pair it started with (#2634). The
        // raw model travels; the chip shortens it to the name
        // a click changes (#3290).
        // #3313: the pair answering a remote conversation is
        // the crab's, read from its facts. Asking the local
        // bridge named this machine's last pick, which is the
        // same class of bug the footer's place had.
        // #3373: the arm is keyed on the remote being open, not on its facts.
        // Keyed on the facts, a host that had not answered (or answered no
        // model) fell through to the local bridge, and the footer named this
        // machine's model under the crab's conversation.
        let model = if self.instance_remote_open() {
            remote_chrome_model(self.remote_facts())
        } else {
            match agent_bridge::bridge() {
                Some(b) => match self.chat_session {
                    Some(sid) => {
                        let (_, model) = b.service.provider_pair_for_session(sid);
                        model
                    }
                    None => b.service.provider_model(),
                },
                None => "-".to_string(),
            }
        };
        // The session name leads, as in the TUI footer. The row
        // across the top that used to carry it was removed
        // (#2596), and in a split this footer stands down while
        // each pane's border names its own conversation, so the
        // name is not printed twice anywhere (#2578).
        // The place the footer names is the open
        // conversation's own, never the directory the process
        // was started in (#3036): the launch directory never
        // moves, so a `/cd` could change where the agent works
        // and leave this row pointing at the old project. The
        // branch is read from that same directory, and only
        // when it changes, because `git` is a subprocess.
        let (cwd, branch) = self.footer_place();
        // Split into the runs the row is painted from: the
        // provider/model pair opens `/models` and the
        // directory opens `/cd`, the same two fields the
        // terminal's footer answers a click on (#3276).
        // The name is the conversation's on screen: a paired crab's session is
        // named by that crab (#3365). The local title lookup searched this
        // machine's rail, which has no row for a remote session, so the chip
        // would have named whatever local chat sat underneath the panel.
        let title = match self.remote_transcript.as_ref() {
            Some(remote) if self.instance_remote_open() => remote.title.to_string(),
            _ => self.session_title().unwrap_or_else(|| "chat".to_string()),
        };
        let identity_parts = footer_parts(&title, &model, &cwd, &branch);
        div()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap_3()
            .w_full()
            // The single-session dock owns this row now: it is
            // the bottom half of the composer card, under the
            // hairline. It needs its own padding because the
            // chat column's `gap_3` no longer separates it
            // from the input, and a bare text row would sit
            // on the card's rounded bottom edge. The split
            // arm above yields an empty row, so a pane footer
            // keeps the chrome it already had.
            //
            // The row pads the card's column minus the hover
            // pill's inset, and each label pads the rest, so
            // every first glyph starts on
            // `CONVERSATION_INSET_REM` (#3114). That is the
            // column the field's own pad and the transcript's
            // gutter + bubble put their words on; the card is
            // already half a rem in from the session's edge, so
            // this row's step is the card's, not the pane's.
            .px(transcript::card_row_inset())
            .py_2()
            // The live identity leads the row: session,
            // provider, model, directory and branch all start
            // on the left edge, where state is read from
            // (#3143 follow-up). It used to open second,
            // behind the Seeker pill, which pushed live state
            // off that edge for a permanent chord label.
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .flex_1()
                    .min_w_0()
                    // The identity clips to its own cell (#3518): what does
                    // not fit ends in an ellipsis here, never under the
                    // Seeker pill that closes the row.
                    .overflow_hidden()
                    // Same 4 as the row's other labels: the
                    // truncated text starts and ends on the
                    // composer's column, not on the raw pad
                    // (#3114).
                    .px(transcript::hover_pill_inset())
                    .text_xs()
                    .text_color(rgb(palette::current().text_faint))
                    .children(
                        identity_parts
                            .into_iter()
                            .enumerate()
                            .flat_map(|(index, part)| {
                                // The separator is its own plain
                                // run, so a click never lands on
                                // the gap between two fields.
                                let gap = (index > 0).then(|| {
                                    div()
                                        .id(("footer-gap", index))
                                        .flex_none()
                                        .child(SharedString::from(" · "))
                                });
                                let label = SharedString::from(part.text);
                                // A clickable run carries the same
                                // pill affordance as the Seeker
                                // hint: pointer cursor and a hover
                                // fill, so the door is visible
                                // before it is pressed. Every run
                                // is stateful on purpose: a click
                                // handler only exists on the
                                // stateful element form, and the
                                // #3114 scanner reads this row up
                                // to the first erase call, so this
                                // closure erases nothing.
                                let cell = match part.kind {
                                    // The session name is the rail's
                                    // door (#3290): switching lives
                                    // there, so the chip opens it
                                    // rather than only the chord. It
                                    // OPENS, never toggles: the ask
                                    // was a door to the switcher, not
                                    // a second close button.
                                    //
                                    // It truncates like the folder chip
                                    // (#3518): a `flex_none` name kept its
                                    // full width in a narrow pane, squeezed
                                    // the folder to nothing and pushed the
                                    // model under the Seeker pill.
                                    FooterPartKind::Sessions => div()
                                        .id(("footer-part", index))
                                        .min_w_0()
                                        .truncate()
                                        .rounded_sm()
                                        .cursor_pointer()
                                        .hover(|d| d.bg(rgb(palette::current().panel_hi)))
                                        .on_click(cx.listener(
                                            |this, _ev: &gpui::ClickEvent, _window, cx| {
                                                this.set_rail_open(true, cx);
                                            },
                                        ))
                                        .child(label),
                                    FooterPartKind::Models => div()
                                        .id(("footer-part", index))
                                        .flex_none()
                                        .rounded_sm()
                                        .cursor_pointer()
                                        .hover(|d| d.bg(rgb(palette::current().panel_hi)))
                                        .on_click(cx.listener(
                                            |this, _ev: &gpui::ClickEvent, _window, cx| {
                                                // The pane the
                                                // reader is in,
                                                // as `/models`
                                                // itself resolves
                                                // it.
                                                let session = this.focused_pane();
                                                this.open_models(None, session, cx);
                                            },
                                        ))
                                        .child(label),
                                    FooterPartKind::Directory => div()
                                        .id(("footer-part", index))
                                        .min_w_0()
                                        .truncate()
                                        .rounded_sm()
                                        .cursor_pointer()
                                        .hover(|d| d.bg(rgb(palette::current().panel_hi)))
                                        .on_click(cx.listener(
                                            |this, _ev: &gpui::ClickEvent, _window, cx| {
                                                this.open_cd_picker(cx);
                                            },
                                        ))
                                        .child(label),
                                };
                                gap.into_iter().chain(std::iter::once(cell))
                            }),
                    ),
            )
            // The Seeker opens with a chord nothing on
            // screen named (#2747). The hint is permanent and
            // clickable: a hover tooltip is invisible to
            // exactly the people who need it, and the chord
            // printed matches the platform the window runs on.
            // It closes the row on the right edge now, so the
            // identity keeps the left one (#3143).
            //
            // #3143 kept a rail chord LABEL off this row,
            // and that still holds: labels are advice, and
            // the rail has doors of its own. The difference
            // now (#3290) is that the session chip IS a rail
            // door, so the row carries the door without
            // carrying the advice.
            //
            // The pill rests on the row's own ink, not the
            // brighter muted token (#3146). It shares this row
            // with live state, and a chord label is advice: at
            // `text_muted` it was the loudest thing in a footer
            // of faint chrome, so the eye landed on the chord
            // before the session it was describing.
            .child(
                div()
                    .id("seeker-hint")
                    .flex()
                    .flex_none()
                    .flex_row()
                    .items_center()
                    .gap_1()
                    .rounded_sm()
                    .px(transcript::hover_pill_inset())
                    .text_xs()
                    .text_color(rgb(palette::current().text_faint))
                    .cursor_pointer()
                    .hover(|d| d.bg(rgb(palette::current().panel_hi)))
                    .on_click(cx.listener(|this, _ev: &gpui::ClickEvent, _window, cx| {
                        this.open_finder(cx);
                    }))
                    .child(SharedString::from(
                        opencrabs::ui_core::palette::seeker_chord_label(),
                    ))
                    .child("· seek")
                    // The same dropdown arrow as every other
                    // chip on the row (#3290): the pill is a
                    // door, so it says so.
                    .child(SharedString::from(crate::status::DOWN_ARROW)),
            )
            .into_any_element()
    }
}
