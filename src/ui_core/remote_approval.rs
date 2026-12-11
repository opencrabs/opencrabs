//! A remote crab asking before it runs a tool, as the window holds it
//! (#3251, the window's half of #3249).
//!
//! A turn on a paired crab can reach a tool that needs a human's yes. The
//! crab publishes [`Event::ApprovalRequested`] on the session's event stream
//! and waits for `session/approval-answer`. Before this the window logged the
//! event and dropped it, so the wait always ran out and the tool was denied
//! without anyone being asked.
//!
//! What lives here has no toolkit in it: which cards wait on which session,
//! when one is gone, what an answer's reply means, and how the tool's input
//! is printed so the card cannot show one command while the crab runs
//! another. The window draws the card from this state.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::time::{Duration, Instant};

use serde_json::Value;
use uuid::Uuid;

use crate::remote::events::Event;
use crate::remote::instance_client::{Failure, failure_of};
use crate::services::remote_approval::APPROVAL_TIMEOUT;

/// One tool waiting for a yes or a no on a remote crab.
#[derive(Debug, Clone, PartialEq)]
pub struct PendingApproval {
    /// What the answer names to reach the request.
    pub request_id: Uuid,
    /// The tool that wants to run, escaped ([`visible`]).
    pub tool_name: String,
    /// What the tool says it does, escaped.
    pub tool_description: String,
    /// Everything the model gave the tool, as the card prints it
    /// ([`describe`]).
    pub input: String,
    /// What the tool may touch, escaped.
    pub capabilities: Vec<String>,
    /// When the crab stops waiting and denies the tool: what the event says
    /// is left of the crab's wait, counted from the moment it reached this
    /// window.
    pub deadline: Instant,
    /// An answer is on its way to the crab: the buttons stand down.
    pub sending: bool,
    /// The crab refused the answer; its words, shown on the card.
    pub refusal: Option<String>,
}

impl PendingApproval {
    /// Whole seconds the crab still waits at `now`, for the countdown.
    pub fn seconds_left(&self, now: Instant) -> u64 {
        self.deadline.saturating_duration_since(now).as_secs()
    }
}

/// The pending approval `event` asks for, with its session, or `None` for
/// every other event. `now` is when the event reached the window.
///
/// The wait is the crab's `expires_in_ms`, never more than the crab's own
/// ceiling: a replayed request arrives with what is left of it, so the
/// countdown ends when the crab's does.
pub fn from_event(event: &Event, now: Instant) -> Option<(Uuid, PendingApproval)> {
    let Event::ApprovalRequested {
        session_id,
        request_id,
        tool_name,
        tool_description,
        tool_input,
        capabilities,
        expires_in_ms,
    } = event
    else {
        return None;
    };
    let left = Duration::from_millis(*expires_in_ms).min(APPROVAL_TIMEOUT);
    Some((
        *session_id,
        PendingApproval {
            request_id: *request_id,
            tool_name: visible(tool_name),
            tool_description: visible(tool_description),
            input: describe(tool_input),
            capabilities: capabilities.iter().map(|c| visible(c)).collect(),
            deadline: now + left,
            sending: false,
            refusal: None,
        },
    ))
}

/// A tool's whole input as the card prints it: every field, pretty JSON, so
/// a newline inside a command reads as `\n` and no field can hide behind
/// another. Never cut: what is approved is what was read. Characters that
/// draw nothing or reorder the text are shown as escapes ([`visible`]).
pub fn describe(input: &Value) -> String {
    if input.is_null() {
        return String::new();
    }
    let full = serde_json::to_string_pretty(input).unwrap_or_else(|_| input.to_string());
    visible(&full)
}

/// `text` with every character that draws nothing or reorders what is drawn
/// (bidi controls, zero-width and other format characters, the line and
/// paragraph separators U+2028/U+2029, controls other than the newline)
/// written as `\u{..}`, so the card cannot show one command while the crab
/// runs another.
pub fn visible(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if hides(c) {
            let _ = write!(out, "\\u{{{:04x}}}", u32::from(c));
        } else {
            out.push(c);
        }
    }
    out
}

/// Whether `c` draws nothing, or changes how the text around it is drawn.
pub fn hides(c: char) -> bool {
    (c.is_control() && c != '\n')
        || matches!(
            c,
            '\u{00ad}'
                | '\u{034f}'
                | '\u{061c}'
                | '\u{115f}'
                | '\u{1160}'
                | '\u{17b4}'
                | '\u{17b5}'
                | '\u{180b}'..='\u{180f}'
                | '\u{200b}'..='\u{200f}'
                | '\u{2028}'
                | '\u{2029}'
                | '\u{202a}'..='\u{202e}'
                | '\u{2060}'..='\u{206f}'
                | '\u{3164}'
                | '\u{fe00}'..='\u{fe0f}'
                | '\u{feff}'
                | '\u{ffa0}'
                | '\u{fff9}'..='\u{fffb}'
                | '\u{1bca0}'..='\u{1bca3}'
                | '\u{1d173}'..='\u{1d17a}'
                | '\u{e0000}'..='\u{e0fff}'
        )
}

/// What the crab's reply to an answer means for the card.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AnswerOutcome {
    /// The crab took it; the tool runs or is denied as answered.
    Taken,
    /// The request was no longer waiting (answered elsewhere, or its wait ran
    /// out on the crab first).
    NotPending,
    /// The crab refused the answer, in words the card prints.
    Refused(String),
}

/// The refusal a token without `a2a:manage` gets, in the card's words.
pub const REFUSED_WITHOUT_MANAGE: &str = "the crab refused the response: this pairing has no a2a:manage, so it cannot approve tools. Pair again with a code that includes it (opencrabs connect --scopes read,send,manage).";

/// Read the crab's reply to `session/approval-answer`.
pub fn outcome_of(reply: &anyhow::Result<()>) -> AnswerOutcome {
    let Err(e) = reply else {
        return AnswerOutcome::Taken;
    };
    match failure_of(e) {
        Some(Failure::NotPending) => AnswerOutcome::NotPending,
        Some(Failure::Unauthorized) => AnswerOutcome::Refused(REFUSED_WITHOUT_MANAGE.to_string()),
        Some(Failure::MethodNotFound) => AnswerOutcome::Refused(
            "the crab does not know session/approval-answer: it runs a version without remote approvals, and waiting for it refuses the tool."
                .to_string(),
        ),
        // The crab's own words, escaped like everything else it sends: a
        // refusal is printed on the card too.
        Some(Failure::Other) | None => {
            AnswerOutcome::Refused(visible(&format!("the crab refused the response: {e:#}")))
        }
    }
}

/// What a settled answer leaves for the window to say.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Settled {
    /// The crab took the answer, or there was no card to settle.
    Quiet,
    /// The crab no longer waited for this request; a line for the notices.
    Stale(String),
    /// The crab refused the answer; the card keeps it, buttons back.
    Refused,
}

/// The approval cards of the window, by the session they belong to.
#[derive(Debug, Default)]
pub struct Approvals {
    by_session: HashMap<Uuid, Vec<PendingApproval>>,
}

impl Approvals {
    /// Take `approval` for `session`. `false` when the same request is
    /// already waiting: a replay on reconnect must not stack a second card.
    pub fn ask(&mut self, session: Uuid, approval: PendingApproval) -> bool {
        let cards = self.by_session.entry(session).or_default();
        if cards.iter().any(|c| c.request_id == approval.request_id) {
            return false;
        }
        cards.push(approval);
        true
    }

    /// The card `session` shows at `now`, and how many more wait behind it.
    /// A card past its deadline is gone: the crab already denied the tool.
    pub fn shown(&mut self, session: Uuid, now: Instant) -> Option<(&PendingApproval, usize)> {
        let cards = self.by_session.get_mut(&session)?;
        cards.retain(|c| c.deadline > now);
        if cards.is_empty() {
            self.by_session.remove(&session);
            return None;
        }
        let cards = self.by_session.get(&session)?;
        cards.first().map(|first| (first, cards.len() - 1))
    }

    /// Mark the card `request_id` of `session` as sending. `false` when there
    /// is no such card or an answer is already on its way, so a double click
    /// sends one answer.
    pub fn answering(&mut self, session: Uuid, request_id: Uuid) -> bool {
        let Some(card) = self.by_session.get_mut(&session).and_then(|cards| {
            cards
                .iter_mut()
                .find(|c| c.request_id == request_id && !c.sending)
        }) else {
            return false;
        };
        card.sending = true;
        card.refusal = None;
        true
    }

    /// The crab's reply to an answer. Taken or no longer pending, the card
    /// goes; refused, it stays with the crab's words and the buttons back.
    pub fn settle(&mut self, session: Uuid, request_id: Uuid, outcome: AnswerOutcome) -> Settled {
        let Some(cards) = self.by_session.get_mut(&session) else {
            return Settled::Quiet;
        };
        let Some(at) = cards.iter().position(|c| c.request_id == request_id) else {
            return Settled::Quiet;
        };
        let settled = match outcome {
            AnswerOutcome::Taken => {
                cards.remove(at);
                Settled::Quiet
            }
            AnswerOutcome::NotPending => {
                let card = cards.remove(at);
                Settled::Stale(format!(
                    "{}: the crab was no longer waiting for this approval",
                    card.tool_name
                ))
            }
            AnswerOutcome::Refused(text) => {
                if let Some(card) = cards.get_mut(at) {
                    card.sending = false;
                    card.refusal = Some(text);
                }
                Settled::Refused
            }
        };
        if cards.is_empty() {
            self.by_session.remove(&session);
        }
        settled
    }

    /// The turn of `session` settled: its cards go with it. `true` when one
    /// was waiting.
    pub fn turn_ended(&mut self, session: Uuid) -> bool {
        self.by_session.remove(&session).is_some()
    }

    /// Every card goes: the window now holds another crab.
    pub fn clear(&mut self) {
        self.by_session.clear();
    }

    /// Whether any card waits, on any session.
    pub fn is_empty(&self) -> bool {
        self.by_session.is_empty()
    }
}
