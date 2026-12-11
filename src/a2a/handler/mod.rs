//! JSON-RPC 2.0 handler for A2A protocol operations.
//!
//! Dispatches JSON-RPC methods:
//! - `message/send`   → create task + process message via AgentService; a
//!   slash command runs on the host instead ([`slash`], #3366)
//! - `session/notify` → post a notification into a live session's queue (#23)
//! - `tasks/get`      → retrieve task by ID
//! - `tasks/cancel`   → cancel a running task
//! - `session/list`   → list this host's sessions (instance rail)
//! - `session/transcript` → one session's messages, read-only
//! - `session/topics` → which sessions have topics on and which parent each
//!   topic belongs to, read-only (the rail's tree, #3317)
//! - `tasks/list`     → list A2A tasks, newest first
//! - `session/create` → open an empty session, behind `a2a:send` like a
//!   send that opens one (#3396)
//! - `session/rename`, `session/delete`, `session/topic-create`,
//!   `session/topic-attach`, `session/topics-set`, `session/topics-merge`,
//!   `session/move`, `session/icon` → session writes behind `a2a:manage`
//! - `session/pin` → pin or unpin one of this host's sessions in its
//!   favorites sidecar, behind `a2a:manage` (#3409)
//! - `session/topic-info` → one session's info panel, read-only (#3410)
//! - `session/close` → close or reopen one of this host's topics, behind
//!   `a2a:manage` (#3410)
//! - `message/react` → toggle a reaction on one of this host's rows, behind
//!   `a2a:send` like the message itself (#3367)
//! - `session/truncate-after` → drop every row after an edited one, behind
//!   `a2a:manage`: it deletes the host's answers (#3367)
//! - `channel/status` → the host's channel chip answer for a paired
//!   window (#3316)
//! - `session/previews` → the preview line a paired peer's rail draws, built
//!   from this host's own rows behind `a2a:read` (#3335)
//! - `session/files` → the files one session tracked, for a paired window's
//!   Files card, listed by the window's own reader behind `a2a:read` (#3367)
//! - `session/approval-answer` → answer a remote turn's tool approval
//!   request, behind `a2a:manage`
//! - `blob/upload`    → keep a peer's attachment on this host and answer its
//!   path, behind `a2a:manage` (#3319)
//! - `mission/snapshot` → this host's Mission Control panels for a paired
//!   window, read by the window's own loader, behind `a2a:manage` (#3394)
//! - `usage/view`     → this host's usage ledger for one period, the same way
//!   and behind the same scope (#3394)
//! - `mission/decide` → apply or reject one of this host's RSI proposals from
//!   a paired window's inbox, with the window's own decision, behind
//!   `a2a:manage` (#3401)
//! - `skills/list`    → this host's skills for a paired window's `/skills`,
//!   read by the window's own loader, behind `a2a:read` (#3399)
//! - `projects/list`, `projects/update` → this host's project organizer,
//!   read and written by the window's own executor, behind `a2a:manage`
//!   (#3400)
//!
//! [`gui_stream`] serves one session's live events on `GET /gui/events`
//! (SSE) and `GET /gui/events/ws` (WebSocket).
//!
//! [`dispatch`] routes, [`stores`] holds the shared task maps, and each
//! method has its own module. This file is declarations only — no function
//! definitions live here (CONTRIBUTING.md).

mod approvals;
pub(crate) mod blob;
pub(crate) mod channel;
mod config;
mod cwd;
mod dispatch;
pub mod gui_stream;
mod models;
pub(crate) mod notify;
mod screens;
mod send;
mod session_writes;
mod sessions;
pub(crate) mod slash;
mod stores;
pub mod stream;
pub(crate) mod tasks;
pub(crate) mod voice;

pub use dispatch::dispatch;
// Only the handler tests drive the send path directly; dispatch reaches it as
// `send::handle_send_message`. Re-exporting it unconditionally is an unused
// import in the plain library build, which `-D warnings` refuses (#2874).
#[cfg(test)]
pub(crate) use send::handle_send_message;
pub use stores::{CancelStore, TaskStore, new_cancel_store, new_task_store};
