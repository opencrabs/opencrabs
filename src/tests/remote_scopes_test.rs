use crate::remote::scopes::*;

/// The complete dispatched method surface at time of writing:
/// dispatch.rs (message/send, tasks/get, tasks/list, tasks/cancel,
/// session/list, session/transcript, session/notify, session/notify-status,
/// and the `a2a:manage` session writes and approval answer) + server.rs SSE
/// (message/stream).
const KNOWN_METHODS: &[&str] = &[
    "message/send",
    "message/stream",
    "tasks/get",
    "tasks/list",
    "tasks/cancel",
    // #3323: both read this host's roster and one task's output, and neither
    // writes anything, so a read-only pair may ask them.
    "tasks/running",
    "tasks/output",
    "session/list",
    "session/transcript",
    "session/facts",
    "session/topics",
    // #3335: the rail previews are a look at the host's newest rows, so they
    // ride the read scope like every other rail surface.
    "session/previews",
    // #3367: the files one session tracked, for a paired window's Files
    // card. A path and a size per row, read from the host's own ledger.
    "session/files",
    "channel/status",
    "blob/upload",
    "blob/fetch",
    "session/plan",
    "voice/transcribe",
    "voice/speak",
    "config/get",
    "config/set",
    "config/remove",
    "models/list",
    "models/discover",
    "models/switch",
    "cwd/list",
    "cwd/set",
    "session/notify",
    "session/notify-status",
    "session/create",
    "session/rename",
    "session/delete",
    "session/topic-create",
    "session/topic-attach",
    "session/topics-set",
    "session/topics-merge",
    "session/move",
    "session/icon",
    // #3409: the rail's Pin on a paired crab's row.
    "session/pin",
    // #3410: a paired crab's topic strip, View info and Close topic.
    "session/topic-info",
    "session/close",
    "session/approval-answer",
    "mission/snapshot",
    "usage/view",
    // #3399: the skills list a paired window's `/skills` opens.
    "skills/list",
    // #3400: the project organizer a paired window's `/projects` opens.
    "projects/list",
    "projects/update",
    // #3401: apply / reject from a paired crab's Mission Control inbox.
    "mission/decide",
    // #3367: a reaction on a row of a paired crab's conversation.
    "message/react",
    // #3367: the pencil's cut on a paired crab's conversation.
    "session/truncate-after",
];

/// The session writes and the tool approval answer: every one of them is
/// `a2a:manage` and nothing else. `session/create` is not here (#3396): it
/// rides `a2a:send`, see `a_send_scope_may_open_a_session_and_nothing_more`.
const MANAGE_METHODS: &[&str] = &[
    "session/rename",
    "session/delete",
    "session/topic-create",
    "session/topic-attach",
    "session/topics-set",
    "session/topics-merge",
    // #3376: a topic's parent and a session's icon are ledger writes too.
    "session/move",
    "session/icon",
    // #3409: a pin writes the host's favorites sidecar, a ledger write like
    // the icon beside it.
    "session/pin",
    // #3410: the closed flag refuses new turns on the host's topic.
    "session/close",
    "session/approval-answer",
    "blob/fetch",
    // #3322: both write this host (one its upload store, one its own answer
    // row), so neither may ride a peer's read-only token.
    "voice/transcribe",
    "voice/speak",
    "config/set",
    "config/remove",
    "models/switch",
    "cwd/set",
    // #3394: the screens a paired window opens read the owner's crons,
    // spend and RSI journal, so they ride the owner bar, not `read`.
    "mission/snapshot",
    "usage/view",
    // #3400: the organizer's read carries each session's spend and working
    // directory, and its writes change the owner's ledger.
    "projects/list",
    "projects/update",
    // #3401: a decision installs a tool, a command or a skill on the host.
    "mission/decide",
    // #3367: an edit's cut deletes every row after the edited one, the
    // host's answers included: destructive, like `session/delete`.
    "session/truncate-after",
];

#[test]
fn every_dispatched_method_has_a_scope() {
    for m in KNOWN_METHODS {
        assert!(
            scope_for_method(m).is_some(),
            "{m} missing from scope table"
        );
    }
}

/// The dispatcher is the real method surface, so it is read from there and
/// not from a hand-kept list: a method routed without a scope entry is a
/// method nobody gated, and a method scoped but never routed is a promise
/// the wire does not keep (#3312).
#[test]
fn the_dispatcher_and_the_scope_table_agree() {
    let dispatch = include_str!("../a2a/handler/dispatch.rs");
    let mut routed: Vec<&str> = Vec::new();
    for line in dispatch.lines() {
        let trimmed = line.trim();
        let Some(rest) = trimmed.strip_prefix('"') else {
            continue;
        };
        let Some((method, _)) = rest.split_once('"') else {
            continue;
        };
        if !method.contains('/') {
            continue;
        }
        routed.push(method);
    }
    assert!(
        routed.contains(&"cwd/list") && routed.contains(&"cwd/set"),
        "the directory methods must be routed: {routed:?}"
    );
    for method in &routed {
        assert!(
            scope_for_method(method).is_some(),
            "{method} is routed but has no scope: an ungated method"
        );
        assert!(
            KNOWN_METHODS.contains(method),
            "{method} is routed but missing from KNOWN_METHODS"
        );
    }
    for method in KNOWN_METHODS {
        // `message/stream` is the one method the SSE path in `a2a::server`
        // answers, not the dispatcher, so it is routed in the other file.
        if *method == "message/stream" {
            assert!(
                include_str!("../a2a/server.rs").contains("\"message/stream\""),
                "message/stream must be routed by the SSE path"
            );
            continue;
        }
        assert!(
            routed.contains(method),
            "{method} is in KNOWN_METHODS but the dispatcher never routes it"
        );
    }
}

#[test]
fn unknown_methods_are_not_gated_here() {
    assert_eq!(scope_for_method("agent/info"), None);
    assert_eq!(scope_for_method("nonexistent/method"), None);
    assert_eq!(scope_for_method(""), None);
}

#[test]
fn scope_assignment_matrix() {
    assert_eq!(scope_for_method("tasks/get"), Some(SCOPE_READ));
    assert_eq!(scope_for_method("session/topics"), Some(SCOPE_READ));
    // #3410: the info panel is a look at one topic, like the grouping read.
    assert_eq!(scope_for_method("session/topic-info"), Some(SCOPE_READ));
    assert_eq!(scope_for_method("session/close"), Some(SCOPE_MANAGE));
    assert_eq!(scope_for_method("session/notify-status"), Some(SCOPE_READ));
    assert_eq!(scope_for_method("tasks/list"), Some(SCOPE_READ));
    assert_eq!(scope_for_method("session/list"), Some(SCOPE_READ));
    assert_eq!(scope_for_method("session/transcript"), Some(SCOPE_READ));
    assert_eq!(scope_for_method("session/plan"), Some(SCOPE_READ));
    assert_eq!(scope_for_method("config/get"), Some(SCOPE_READ));
    assert_eq!(scope_for_method("models/list"), Some(SCOPE_READ));
    assert_eq!(scope_for_method("cwd/list"), Some(SCOPE_READ));
    // #3399: the skills list is a look, like a transcript; running a pick
    // rides the send scope as any other turn does.
    assert_eq!(scope_for_method("skills/list"), Some(SCOPE_READ));
    // #3367: the Files card's listing is a look at one session, less than
    // its transcript (whose tool calls carry the same paths and contents).
    assert_eq!(scope_for_method("session/files"), Some(SCOPE_READ));
    assert_eq!(scope_for_method("message/send"), Some(SCOPE_SEND));
    assert_eq!(scope_for_method("message/stream"), Some(SCOPE_SEND));
    assert_eq!(scope_for_method("tasks/cancel"), Some(SCOPE_SEND));
    assert_eq!(scope_for_method("session/notify"), Some(SCOPE_SEND));
    assert_eq!(scope_for_method("session/create"), Some(SCOPE_SEND));
    // #3367: a reaction is the reader's own mark on a row it was sent, the
    // same class of write as the message itself, and it destroys nothing.
    assert_eq!(scope_for_method("message/react"), Some(SCOPE_SEND));
    // #3476: an upload is the attachment half of a send.
    assert_eq!(scope_for_method("blob/upload"), Some(SCOPE_SEND));
    for m in MANAGE_METHODS {
        assert_eq!(scope_for_method(m), Some(SCOPE_MANAGE), "{m}");
    }
}

/// #3396: a window's New opens the session on the host before the first
/// message, so a `read,send` pairing has to be allowed `session/create`. It
/// grants nothing new: a `message/send` without a context already makes the
/// host open a session. Every other session write stays `a2a:manage`.
#[test]
fn a_send_scope_may_open_a_session_and_nothing_more() {
    let send_only = vec![SCOPE_SEND.to_string()];
    let create = scope_for_method("session/create").expect("session/create is gated");
    assert!(allows(&send_only, create), "send may name a new session");
    assert!(!is_elevated(create), "opening a session is not elevated");
    for m in ["session/delete", "session/rename"] {
        let s = scope_for_method(m).expect("a session write is gated");
        assert_eq!(s, SCOPE_MANAGE, "{m}");
        assert!(!allows(&send_only, s), "send may not {m}");
    }
}

/// #3396 moved `session/create` from `manage` to `send`. A manage-only
/// pairing held it before the move and keeps it: the gate takes either.
/// Every other method still needs exactly its own scope.
#[test]
fn session_create_takes_send_or_manage() {
    let of = |s: &[&str]| s.iter().map(|x| x.to_string()).collect::<Vec<_>>();
    assert!(method_allowed(&of(&[SCOPE_SEND]), "session/create"));
    assert!(method_allowed(&of(&[SCOPE_MANAGE]), "session/create"));
    assert!(!method_allowed(&of(&[SCOPE_READ]), "session/create"));
    assert!(!method_allowed(&of(&[SCOPE_MANAGE]), "message/send"));
    assert!(!method_allowed(&of(&[SCOPE_SEND]), "session/delete"));
    assert!(method_allowed(&of(&[SCOPE_READ]), "no/such-method"));
}

/// #3476: every default pairing (`opencrabs connect`, the GUI share card)
/// mints `read,send`, and `blob/upload` sat behind `a2a:manage`, so a paired
/// window or phone could send a message but never attach a file to it. The
/// upload rides `send` now; reading the host's disk (`blob/fetch`) and the
/// destructive writes stay `manage`, and a manage-only pairing that could
/// upload before keeps it.
#[test]
fn a_default_pairing_may_upload_but_not_fetch_or_delete() {
    let of = |s: &[&str]| s.iter().map(|x| x.to_string()).collect::<Vec<_>>();
    let base = of(&[SCOPE_READ, SCOPE_SEND]);
    assert!(
        method_allowed(&base, "blob/upload"),
        "a send pairing attaches"
    );
    assert!(
        !method_allowed(&base, "blob/fetch"),
        "but never reads the disk"
    );
    assert!(!method_allowed(&base, "session/delete"));
    assert!(
        !is_elevated(SCOPE_SEND),
        "uploading needs no elevated scope"
    );
    assert!(method_allowed(&of(&[SCOPE_MANAGE]), "blob/upload"));
    assert!(!method_allowed(&of(&[SCOPE_READ]), "blob/upload"));
    assert!(!method_allowed(&of(&[SCOPE_COWORK]), "blob/upload"));
    assert!(!method_allowed(&of(&[SCOPE_MANAGE]), "message/send"));
}

#[test]
fn known_scopes_validate() {
    assert!(is_known_scope(SCOPE_READ));
    assert!(is_known_scope(SCOPE_SEND));
    assert!(is_known_scope(SCOPE_MANAGE));
    assert!(is_known_scope(SCOPE_COWORK));
    assert!(!is_known_scope("a2a:admin"));
    assert!(!is_known_scope("a2a:*"));
    assert!(!is_known_scope(""));
    assert!(!is_known_scope("A2A:READ"));
}

#[test]
fn allows_is_exact_membership() {
    let read_only = vec![SCOPE_READ.to_string()];
    let full = vec![SCOPE_READ.to_string(), SCOPE_SEND.to_string()];
    assert!(allows(&read_only, SCOPE_READ));
    assert!(!allows(&read_only, SCOPE_SEND));
    assert!(allows(&full, SCOPE_READ));
    assert!(allows(&full, SCOPE_SEND));
    assert!(!allows(&[], SCOPE_READ));
}

#[test]
fn every_known_method_maps_to_a_known_scope() {
    for m in KNOWN_METHODS {
        let s = scope_for_method(m).expect("known method");
        assert!(is_known_scope(s), "{m} maps to unknown scope {s}");
    }
}

#[test]
fn base_and_elevated_stay_disjoint_and_known() {
    for s in ALL_SCOPES {
        assert!(is_known_scope(s), "{s} is not mintable");
    }
    // Base and elevated never overlap: a scope is either the default
    // posture or an explicit grant, never both. Co-work (#3447) sits in
    // neither list: it is minted only by name, and it grants no writes,
    // so the old "every scope is exactly one of base or elevated" claim
    // is retired alongside it.
    for s in BASE_SCOPES {
        assert!(
            !ELEVATED_SCOPES.contains(s),
            "{s} is both base and elevated"
        );
    }
    for s in ELEVATED_SCOPES {
        assert!(!BASE_SCOPES.contains(s), "{s} is both elevated and base");
    }
    assert!(is_elevated(SCOPE_MANAGE));
    assert!(!is_elevated(SCOPE_READ));
    assert!(!is_elevated(SCOPE_SEND));
    assert!(!is_elevated(SCOPE_COWORK));
    assert!(!is_elevated("a2a:root"));
}

#[test]
fn only_session_writes_need_an_elevated_scope() {
    for m in KNOWN_METHODS {
        let s = scope_for_method(m).expect("known method");
        assert_eq!(
            is_elevated(s),
            MANAGE_METHODS.contains(m),
            "{m} maps to {s}"
        );
    }
}

#[test]
fn holding_manage_does_not_imply_read_or_send() {
    let manage_only = vec![SCOPE_MANAGE.to_string()];
    assert!(allows(&manage_only, SCOPE_MANAGE));
    assert!(!allows(&manage_only, SCOPE_READ));
    assert!(!allows(&manage_only, SCOPE_SEND));
}

/// Co-work (#3447): a cowork credential is a read credential with a WHERE.
/// It may call every look method, it never writes, and it is not elevated.
/// WHERE it may look is the selection gate in `a2a::server`, on top of this.
#[test]
fn a_cowork_scope_reads_but_never_writes() {
    let cowork = vec![SCOPE_COWORK.to_string()];
    for m in [
        "session/list",
        "session/transcript",
        "session/topics",
        "session/previews",
        "session/files",
        "session/plan",
        "tasks/running",
        "tasks/output",
    ] {
        assert!(method_allowed(&cowork, m), "cowork may read {m}");
    }
    for m in [
        "message/send",
        "session/create",
        "session/delete",
        "session/rename",
        "config/set",
        "models/switch",
    ] {
        assert!(!method_allowed(&cowork, m), "cowork may not {m}");
    }
    assert!(!is_elevated(SCOPE_COWORK), "co-work is a base scope");
}
