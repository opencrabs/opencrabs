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
    "session/list",
    "session/transcript",
    "session/facts",
    "config/get",
    "config/set",
    "config/remove",
    "models/list",
    "models/discover",
    "models/switch",
    "session/notify",
    "session/notify-status",
    "session/create",
    "session/rename",
    "session/delete",
    "session/topic-create",
    "session/topic-attach",
    "session/topics-set",
    "session/topics-merge",
    "session/approval-answer",
];

/// The session writes and the tool approval answer: every one of them is
/// `a2a:manage` and nothing else.
const MANAGE_METHODS: &[&str] = &[
    "session/create",
    "session/rename",
    "session/delete",
    "session/topic-create",
    "session/topic-attach",
    "session/topics-set",
    "session/topics-merge",
    "session/approval-answer",
    "config/set",
    "config/remove",
    "models/switch",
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

#[test]
fn unknown_methods_are_not_gated_here() {
    assert_eq!(scope_for_method("agent/info"), None);
    assert_eq!(scope_for_method("nonexistent/method"), None);
    assert_eq!(scope_for_method(""), None);
}

#[test]
fn scope_assignment_matrix() {
    assert_eq!(scope_for_method("tasks/get"), Some(SCOPE_READ));
    assert_eq!(scope_for_method("session/notify-status"), Some(SCOPE_READ));
    assert_eq!(scope_for_method("tasks/list"), Some(SCOPE_READ));
    assert_eq!(scope_for_method("session/list"), Some(SCOPE_READ));
    assert_eq!(scope_for_method("session/transcript"), Some(SCOPE_READ));
    assert_eq!(scope_for_method("config/get"), Some(SCOPE_READ));
    assert_eq!(scope_for_method("models/list"), Some(SCOPE_READ));
    assert_eq!(scope_for_method("message/send"), Some(SCOPE_SEND));
    assert_eq!(scope_for_method("message/stream"), Some(SCOPE_SEND));
    assert_eq!(scope_for_method("tasks/cancel"), Some(SCOPE_SEND));
    assert_eq!(scope_for_method("session/notify"), Some(SCOPE_SEND));
    for m in MANAGE_METHODS {
        assert_eq!(scope_for_method(m), Some(SCOPE_MANAGE), "{m}");
    }
}

#[test]
fn known_scopes_validate() {
    assert!(is_known_scope(SCOPE_READ));
    assert!(is_known_scope(SCOPE_SEND));
    assert!(is_known_scope(SCOPE_MANAGE));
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
fn base_and_elevated_partition_the_known_scopes() {
    for s in ALL_SCOPES {
        assert_ne!(
            BASE_SCOPES.contains(s),
            ELEVATED_SCOPES.contains(s),
            "{s} must be exactly one of base or elevated"
        );
    }
    for s in BASE_SCOPES.iter().chain(ELEVATED_SCOPES) {
        assert!(is_known_scope(s), "{s} is not mintable");
    }
    assert!(is_elevated(SCOPE_MANAGE));
    assert!(!is_elevated(SCOPE_READ));
    assert!(!is_elevated(SCOPE_SEND));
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
