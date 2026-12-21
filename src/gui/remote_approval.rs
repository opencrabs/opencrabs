//! The card a remote crab's tool approval is answered on (#3251).
//!
//! The state is `opencrabs::ui_core::remote_approval`; this is the paint and
//! the three answers. The card sits between the remote conversation and its
//! composer, so it is where the reader already looks, and its buttons stay
//! on screen however long the tool's input is: the input scrolls inside a
//! box of bounded height.

use std::rc::Rc;
use std::time::Instant;

use gpui::{AnyElement, Context, SharedString, div, prelude::*, px, rems, rgb, rgba};
use opencrabs::services::remote_approval::Decision;
use opencrabs::ui_core::remote_approval::{PendingApproval, Settled, outcome_of};
use uuid::Uuid;

use crate::dashboard_state::Dashboard;
use crate::theme::BASE_REM;
use crate::{logging, palette, transcript};

/// The tallest the tool input gets on the card, in rems. Past it the input
/// scrolls, so Approve and Deny stay on screen.
pub(crate) const INPUT_MAX_REMS: f32 = 15.0;

/// The handlers the card's three buttons call.
pub(crate) struct CardActions {
    pub(crate) approve: transcript::ClickHandler,
    pub(crate) allow_turn: transcript::ClickHandler,
    pub(crate) deny: transcript::ClickHandler,
}

/// The card: the tool, its whole input, the time left, and Approve, Allow
/// for this turn and Deny. While an answer is on its way the buttons give
/// way to a line saying so; a refusal is printed above them.
pub(crate) fn card(
    approval: &PendingApproval,
    more: usize,
    now: Instant,
    actions: CardActions,
) -> AnyElement {
    let p = palette::current();
    let title = format!(
        "the crab asks to run {} (declines in {}s)",
        approval.tool_name,
        approval.seconds_left(now)
    );
    // Every text child takes `min_w_0` so it wraps inside the card instead of
    // running past the panel's edge.
    let line = |text: String, color: u32| {
        div()
            .w_full()
            .min_w_0()
            .text_xs()
            .text_color(rgb(color))
            .child(SharedString::from(text))
    };
    let mut col = div()
        .id("remote-approval-card")
        .flex()
        .flex_col()
        .items_start()
        .gap_1()
        .mx_2()
        .mt_1()
        .px_3()
        .py_2()
        .min_w_0()
        .rounded(px(transcript::MESSAGE_RADIUS - 4.0))
        .border_1()
        .border_color(rgba((p.accent << 8) | 0x88))
        .bg(rgb(p.panel_hi))
        .child(
            div()
                .w_full()
                .min_w_0()
                .text_size(rems(transcript::PLAIN_TEXT_SIZE / BASE_REM))
                .text_color(rgb(p.text_normal))
                .child(SharedString::from(title)),
        );
    if !approval.tool_description.is_empty() {
        col = col.child(line(approval.tool_description.clone(), p.text_faint));
    }
    if !approval.capabilities.is_empty() {
        col = col.child(line(
            format!("pode tocar em: {}", approval.capabilities.join(", ")),
            p.text_faint,
        ));
    }
    if !approval.input.is_empty() {
        col = col.child(
            // Bounded and scrollable: a huge input is read whole without
            // pushing the buttons off the card. Scroll is state in GPUI, so
            // the box carries an id before `overflow_y_scroll`.
            div()
                .id("remote-approval-input")
                .w_full()
                .min_w_0()
                .max_h(rems(INPUT_MAX_REMS))
                .overflow_y_scroll()
                .px_2()
                .py_1()
                .rounded_md()
                .bg(rgb(p.panel))
                .text_xs()
                .text_color(rgb(p.text_muted))
                .child(SharedString::from(approval.input.clone())),
        );
    }
    if more > 0 {
        col = col.child(line(format!("{more} more waiting"), p.text_faint));
    }
    if let Some(refusal) = &approval.refusal {
        col = col.child(line(refusal.clone(), p.red));
    }
    if approval.sending {
        return col
            .child(line("sending the response…".to_string(), p.text_faint))
            .into_any_element();
    }
    let button =
        |id: &'static str, label: &'static str, ink: u32, pick: transcript::ClickHandler| {
            div()
                .id(SharedString::from(id))
                .flex_none()
                .px_3()
                .py_1()
                .rounded(px(transcript::MESSAGE_RADIUS - 4.0))
                .border_1()
                .border_color(rgba(0xffffff1a))
                .hover(|d| d.bg(rgba(0xffffff14)).border_color(rgba(0xffffff33)))
                .text_xs()
                .text_color(rgb(ink))
                .cursor_pointer()
                .child(SharedString::from(label))
                .on_click(move |ev, window, app| pick(ev, window, app))
        };
    col.child(
        div()
            .flex()
            .flex_row()
            .flex_wrap()
            .gap_2()
            .child(button(
                "remote-approval-approve",
                "Approve",
                p.accent,
                actions.approve,
            ))
            .child(button(
                "remote-approval-allow-turn",
                "Allow for this turn",
                p.text_normal,
                actions.allow_turn,
            ))
            .child(button("remote-approval-deny", "Deny", p.red, actions.deny)),
    )
    .into_any_element()
}

impl Dashboard {
    /// Send `decision` for the card `request_id` of `session` to the crab
    /// the window holds, off the window's thread. The reply settles the card:
    /// taken or stale it goes, refused it stays with the crab's words.
    pub(crate) fn answer_remote_approval(
        &mut self,
        session: Uuid,
        request_id: Uuid,
        decision: Decision,
        cx: &mut Context<Self>,
    ) {
        let Some(crab) = self.remote_crab() else {
            return;
        };
        if !self.remote_approvals.answering(session, request_id) {
            return;
        }
        cx.notify();
        cx.spawn(async move |this, cx| {
            let reply = crab
                .run("remote-approval-answer", move |crab| async move {
                    crab.require_remote()?
                        .answer_approval(session, request_id, decision)
                        .await
                })
                .await;
            let outcome = outcome_of(&reply);
            let _ = this.update(cx, |this, cx| {
                match this.remote_approvals.settle(session, request_id, outcome) {
                    Settled::Quiet | Settled::Refused => {}
                    Settled::Stale(line) => {
                        logging::info(&format!("instances: {line}"));
                        if let Some(t) = this
                            .remote_transcript
                            .as_mut()
                            .filter(|t| t.session_id == session)
                        {
                            t.notice = Some(SharedString::from(line));
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// The approval card of the remote conversation on screen, if one waits.
    pub(crate) fn remote_approval_row(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let session = self.remote_transcript.as_ref()?.session_id;
        let now = Instant::now();
        let (approval, more) = self.remote_approvals.shown(session, now)?;
        let approval = approval.clone();
        let request_id = approval.request_id;
        let pick = |decision: Decision| -> transcript::ClickHandler {
            Rc::new(cx.listener(
                move |this: &mut Self, _ev: &gpui::ClickEvent, _window, cx| {
                    cx.stop_propagation();
                    this.answer_remote_approval(session, request_id, decision, cx);
                },
            ))
        };
        let actions = CardActions {
            approve: pick(Decision::Approve),
            allow_turn: pick(Decision::AllowTurn),
            deny: pick(Decision::Deny),
        };
        Some(card(&approval, more, now, actions))
    }
}
