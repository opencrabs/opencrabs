//! Capability scopes for remote A2A access.
//!
//! Four scopes, plain wire strings, stored verbatim on pairing codes and
//! session tokens:
//!
//! | Scope        | Grants                                                  |
//! |--------------|---------------------------------------------------------|
//! | `a2a:read`   | `tasks/get`, `tasks/list`, `tasks/running`, `tasks/output`, `session/list`, `session/transcript`, `session/facts`, `session/plan`, `session/topics`, `session/previews`, `session/files`, `session/topic-info`, `channel/status`, `session/notify-status`, `config/get`, `models/list`, `models/discover`, `cwd/list` |
//! | `a2a:send`   | `message/send`, `message/stream`, `tasks/cancel`, `session/notify`, `session/create`, `message/react`, `blob/upload` |
//! | `a2a:manage` | `session/rename`, `session/delete`, `session/topic-create`, `session/topic-attach`, `session/topics-set`, `session/topics-merge`, `session/move`, `session/icon`, `session/pin`, `session/close`, `session/truncate-after`, `session/approval-answer`, `blob/fetch`, `voice/transcribe`, `voice/speak`, `config/set`, `config/remove`, `models/switch`, `cwd/set` |
//! | `a2a:cowork` | the `a2a:read` verb set, narrowed to the session selection the pairing code carries (#3447): `session/list` and `session/topics` filter to the picked ids, the per-session reads refuse an unpicked id |
//!
//! Rules:
//! - Scopes only ever narrow: a pairing exchange picks a subset of
//!   [`ALL_SCOPES`], never adds to what the code carried.
//! - [`ELEVATED_SCOPES`] are never granted by default: a pairing code carries
//!   them only when the operator named them, and the open loopback posture
//!   (no api_key) holds [`BASE_SCOPES`] only.
//! - The config `[a2a].api_key` bearer implicitly holds every scope
//!   (full access, backward compatible with existing callers).
//! - Flat strings, exact membership: no wildcards, no hierarchy, no
//!   implication graph. A scope check is one string comparison.
//! - Unknown JSON-RPC methods get no scope gate here; the dispatcher
//!   rejects them with `MethodNotFound` regardless of credentials.

/// Read-only scope: fetch task state, check notification delivery.
pub const SCOPE_READ: &str = "a2a:read";
/// Operate scope: send/stream messages, cancel tasks, push notifications,
/// and open a session (`session/create`, #3396).
///
/// Opening a session grants nothing new: a `message/send` without a context
/// already makes the host open one, so a send-scoped peer could always create
/// sessions. `session/create` only lets it name the session before the first
/// message, which a window's New needs to show the conversation that message
/// lands in. Renaming, deleting and every other session write stay
/// [`SCOPE_MANAGE`].
pub const SCOPE_SEND: &str = "a2a:send";
/// Ledger-write scope: rename and delete sessions, shape topics, and answer a
/// remote turn's tool approval request. Creating a session is `send` (#3396).
/// Elevated: held only when the operator asked for it by name.
pub const SCOPE_MANAGE: &str = "a2a:manage";
/// Co-work scope (#3447): the read verb set, narrowed to the session
/// selection the pairing code carries. The operator picked WHICH sessions a
/// peer may see; this scope says the peer may look, the selection says where.
/// Held only by a minted co-work code, never by the loopback posture (not in
/// [`BASE_SCOPES`]) and never implying writes (not in [`ELEVATED_SCOPES`]).
pub const SCOPE_COWORK: &str = "a2a:cowork";

/// Every scope the system knows. Mint-time validation rejects anything
/// else so stored state never contains typos that silently grant nothing.
pub const ALL_SCOPES: &[&str] = &[SCOPE_READ, SCOPE_SEND, SCOPE_MANAGE, SCOPE_COWORK];

/// The non-elevated scopes: what a credential holds when nobody named
/// anything more. `opencrabs connect` defaults to exactly these.
pub const BASE_SCOPES: &[&str] = &[SCOPE_READ, SCOPE_SEND];

/// Scopes a credential carries only when the operator named them. Every
/// default the pairing surface offers stays inside the complement.
pub const ELEVATED_SCOPES: &[&str] = &[SCOPE_MANAGE];

/// The scope required by one JSON-RPC method, or `None` when the method
/// needs no scope gate (unknown methods: the dispatcher rejects them).
///
/// Keep in sync with the method surface in `src/a2a/handler/dispatch.rs`
/// and the SSE path in `src/a2a/server.rs`. The exhaustiveness test below
/// is the guard.
pub fn scope_for_method(method: &str) -> Option<&'static str> {
    match method {
        "tasks/get"
        | "tasks/list"
        // #3323: what this crab is running, and the tail of one task's
        // output. Both are LOOKS: the roster is a snapshot and the tail is
        // read from a file the host owns. Neither writes, so neither needs
        // the elevated scope.
        | "tasks/running"
        | "tasks/output"
        | "session/list"
        | "session/transcript"
        | "session/facts"
        | "session/plan"
        | "session/topics"
        // #3335: the rail's one-line previews, read from the host's own
        // message ledger. A look, not a write: nothing on this host changes.
        | "session/previews"
        // #3367: the files one session tracked, for a paired window's Files
        // card. A path and a size per row from the host's own ledger, never
        // a file's content and never a read of the host's disk: less than
        // the transcript `read` already opens, whose tool calls carry the
        // same paths and what was written to them.
        | "session/files"
        // #3410: one topic's info panel, the parent's title, a stamp and a
        // row count. Less than the transcript `read` already opens, and the
        // same class as the grouping `session/topics` serves.
        | "session/topic-info"
        | "channel/status"
        | "session/notify-status"
        | "config/get"
        | "models/list"
        | "models/discover"
        | "cwd/list"
        // #3399: the skills a paired window's `/skills` lists. Prompt
        // templates, read by the host's own loader: a look that writes
        // nothing, and less than the transcripts `read` already opens. A
        // pick runs as a turn, which is `a2a:send`.
        | "skills/list" => Some(SCOPE_READ),
        "message/send" | "message/stream" | "tasks/cancel" | "session/notify"
        // #3396: opening a session grants nothing `message/send` did not
        // already. A send without a context makes the host open a new
        // session, so a send-scoped peer could always create one; this only
        // lets it name the session first, which is what a window's New needs
        // to show the conversation the first message lands in. Every other
        // session write stays `a2a:manage`.
        | "session/create"
        // #3367: a reaction is the reader's own mark on a row of a
        // conversation it may already write into. It destroys nothing (a
        // second toggle takes it back) and touches no other row, so it rides
        // the scope the message itself rides.
        | "message/react"
        // #3476: an upload is the attachment half of a send the peer may
        // already make. Without it a default `read,send` pairing could write
        // into a conversation but not attach a file to it, and the marker
        // named a path on the peer that this host cannot open. The write is
        // fenced: capped at `MAX_UPLOAD_BYTES`, never empty, a sanitised name
        // under `channel_attachments/a2a/` with a millisecond prefix, so it
        // overwrites nothing and reads nothing back. `blob/fetch` reads the
        // host's disk and stays `a2a:manage`.
        | "blob/upload" => Some(SCOPE_SEND),
        "session/rename"
        | "session/delete"
        | "session/topic-create"
        | "session/topic-attach"
        | "session/topics-set"
        | "session/topics-merge"
        // #3376: a topic's parent and a session's icon are ledger writes
        // like the rest of the rail's verbs.
        | "session/move"
        | "session/icon"
        // #3409: a pin writes the host's favorites sidecar, the table its
        // own rail and sessions dialog order by: a write on the owner's view
        // like the icon beside it.
        | "session/pin"
        // #3410: the closed flag refuses new turns on the host's topic, a
        // ledger write like moving it.
        | "session/close"
        // #3367: an edit's cut deletes every row after the edited one, the
        // host's answers included. The words are the reader's own, but the
        // rows that go are not, and none of them comes back: destructive on
        // host data, the class `session/delete` sits in.
        | "session/truncate-after"
        | "session/approval-answer"
        | "blob/fetch"
        // #3322: both write. A take lands in this host's attachment store and
        // a spoken reply appends its clip to this host's own row, which is
        // exactly the class `blob/upload` already sits in. They are services
        // the host performs for a peer, not a peer's writes on its behalf.
        | "voice/transcribe"
        | "voice/speak"
        | "config/set"
        | "config/remove"
        | "models/switch"
        | "cwd/set"
        // #3394: the screens a paired window opens read the owner's crons,
        // spend and RSI journal, the standing `slash::owner_from_scopes`
        // asks of an owner-only command. A look, but not a look for any
        // reader.
        | "mission/snapshot"
        | "usage/view"
        // #3400: the project organizer. Its read carries each session's
        // spend and working directory, the owner data `usage/view` already
        // keeps here, and its writes change the owner's ledger.
        | "projects/list"
        | "projects/update"
        // #3401: apply / reject an RSI proposal. An apply installs a tool, a
        // command or a skill on this host: owner only.
        | "mission/decide" => Some(SCOPE_MANAGE),
        _ => None,
    }
}

/// Is `s` a scope this system knows? Case-sensitive, exact match.
pub fn is_known_scope(s: &str) -> bool {
    ALL_SCOPES.contains(&s)
}

/// Is `s` a scope that must be asked for by name? Exact match.
pub fn is_elevated(s: &str) -> bool {
    ELEVATED_SCOPES.contains(&s)
}

/// Does a session's granted scope list satisfy `required`?
pub fn allows(granted: &[String], required: &str) -> bool {
    granted.iter().map(String::as_str).any(|g| g == required)
}

/// Whether `granted` may call `method`: the gate the server runs before any
/// dispatch. An ungated method passes (the dispatcher answers it, or answers
/// MethodNotFound). `session/create` and `blob/upload` take `a2a:send` or
/// `a2a:manage`: #3396 and #3476 moved them to `send`, and a manage-only
/// pairing that held them before keeps them, so each move only ever widens.
pub fn method_allowed(granted: &[String], method: &str) -> bool {
    match scope_for_method(method) {
        None => true,
        Some(_)
            if matches!(method, "session/create" | "blob/upload")
                && allows(granted, SCOPE_MANAGE) =>
        {
            true
        }
        // Co-work (#3447): a cowork credential reads what `a2a:read` reads.
        // It grants nothing else, and WHERE it may look is enforced by the
        // selection gate in `a2a::server`, on top of this answer.
        Some(required) if required == SCOPE_READ && allows(granted, SCOPE_COWORK) => true,
        Some(required) => allows(granted, required),
    }
}
