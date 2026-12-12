//! The detached commands of a PAIRED crab (#3323).
//!
//! A window holding another crab shows a strip above the composer, a card, a
//! detail modal and a rail badge, and all four read `background_manager()`:
//! the manager of THIS process, which knows nothing about the commands the
//! far side is running. The strip went empty beside a machine in the middle of
//! a build, the card had nothing to open, and the rail said "no work here"
//! about a crab that was busy.
//!
//! The fix is a roster over the wire (`tasks/running`) plus one tail per open
//! detail (`tasks/output`), read on the side that owns the file. Three things
//! are pinned here:
//!
//! 1. The command crosses redacted and the output path is the HOST's, named
//!    and never opened by the window.
//! 2. The roster is what the strip, the card, the detail and the rail read,
//!    before this machine's manager is even asked.
//! 3. A crab that stops answering keeps the last roster instead of blanking
//!    into "nothing is running", which is a different fact.
//!
//! The window is a gpui view, which this crate does not drive in a test; those
//! parts read the window's source, the convention the other remote surface
//! tests follow.

use crate::remote::instance_client::{parse_running_tasks, parse_task_output};
use crate::remote::scopes::{SCOPE_READ, scope_for_method};
use crate::utils::sanitize::redact_command_always;

/// The host side of the two methods.
const HANDLER: &str = include_str!("../a2a/handler/tasks.rs");
/// Where the methods are routed.
const DISPATCH: &str = include_str!("../a2a/handler/dispatch.rs");
/// The roster cache and the three reads the window makes of it.
const ROSTER: &str = include_str!("../gui/remote_tasks.rs");
/// The strip, the card and the detail's refresh.
const TURNS: &str = include_str!("../gui/dashboard_turns.rs");
/// The swap that clears the cache and the rail rows that read it.
const INSTANCES: &str = include_str!("../gui/dashboard_instances.rs");
/// The client that speaks the two methods.
const CLIENT: &str = include_str!("../remote/instance_client.rs");
/// The door the window goes through, and its refusal on this side.
const SOURCE: &str = include_str!("../ui_core/crab_source.rs");

/// One function's body, from its signature to the next item.
fn body<'a>(src: &'a str, signature: &str) -> &'a str {
    let start = src
        .find(signature)
        .unwrap_or_else(|| panic!("{signature} is gone"));
    let rest = &src[start..];
    let end = [
        "\n    /// ",
        "\n    pub(crate) fn ",
        "\n    fn ",
        "\nfn ",
        "\n/// ",
    ]
    .iter()
    .filter_map(|marker| rest.find(marker))
    .min()
    .unwrap_or(rest.len());
    &rest[..end]
}

/// The host scrubs a command before it hands it to another machine (#3323).
///
/// A paired window is somebody else's reader: the far side's owner never got
/// asked, so the redaction that can be switched off on this machine is not
/// switched off here.
#[test]
fn the_command_travels_redacted() {
    let row = body(HANDLER, "pub async fn handle_running_tasks(");
    assert!(
        row.contains("redact_command_always"),
        "a command must be scrubbed before it crosses the wire"
    );
    assert!(
        !row.contains("redact_command("),
        "the config-gated redaction can be turned off, which is not consent here"
    );
    let masked = redact_command_always(r#"curl -H "Authorization: Bearer sk-live-123" https://x"#);
    assert!(
        !masked.contains("sk-live-123") && masked.contains("[REDACTED]"),
        "the token must not survive: {masked}"
    );
}

/// The output path that travels is the host's, and the answer says so (#3323).
///
/// The window names the file so a human can go and look on that machine. It
/// cannot open it, so nothing on this side may resolve it against this disk.
#[test]
fn the_output_path_belongs_to_the_host() {
    let row = body(HANDLER, "pub async fn handle_running_tasks(");
    assert!(
        row.contains(r#""output": task.output().map(|o| o.path().display().to_string())"#),
        "the roster names the host's file, it does not ship the bytes"
    );
    let tail = body(HANDLER, "pub async fn handle_task_output(");
    assert!(
        tail.contains("manager.output_tail(&output, OUTPUT_LINES)"),
        "the tail is read on the side that owns the file"
    );
    assert!(
        !ROSTER.contains("std::fs::read")
            && !ROSTER.contains("File::open")
            && !ROSTER.contains("std::fs::metadata"),
        "the window must never open a path it got from another machine"
    );
    assert!(
        ROSTER.contains("crab.task_output(session, task).await"),
        "the tail has to be asked for over the wire"
    );
}

/// Both methods are reads: they look, they never write (#3323).
#[test]
fn the_roster_is_a_read() {
    assert_eq!(scope_for_method("tasks/running"), Some(SCOPE_READ));
    assert_eq!(scope_for_method("tasks/output"), Some(SCOPE_READ));
    assert!(
        DISPATCH.contains(r#""tasks/running" =>"#) && DISPATCH.contains(r#""tasks/output" =>"#),
        "the dispatcher has to route what the scope table gates"
    );
}

/// A roster of one task parses, and a thin answer does not blow up (#3323).
#[test]
fn the_roster_parser_takes_what_the_host_sends() {
    let value = serde_json::json!({
        "tasks": [{
            "id": "0f9a3c1e-1d2b-4a5f-8c7d-6e5f4a3b2c1d",
            "session": "1b2c3d4e-5f60-4718-9a2b-3c4d5e6f7081",
            "label": "cargo test",
            "command": "cargo test --all-features",
            "tag": "detached",
            "elapsedSecs": 42,
            "output": "/home/host/.opencrabs/tasks/abc.log",
            "cancellable": true
        }]
    });
    let rows = parse_running_tasks(&value).expect("a roster of one");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].label, "cargo test");
    assert_eq!(rows[0].elapsed_secs, 42);
    assert_eq!(rows[0].tag, "detached");
    assert!(rows[0].cancellable);
    assert_eq!(
        rows[0].output.as_deref(),
        Some("/home/host/.opencrabs/tasks/abc.log"),
        "the host's path is carried as a name"
    );

    // A host that names no command still answers a row: the strip prints the
    // label, and an empty label would read as a bug rather than as a task.
    let thin = serde_json::json!({ "tasks": [{ "id": "x", "session": "y", "label": "sleep 5" }] });
    let rows = parse_running_tasks(&thin).expect("a thin roster");
    assert_eq!(rows[0].command, None);
    assert_eq!(rows[0].tag, "detached");
    assert!(!rows[0].cancellable);

    assert!(
        parse_running_tasks(&serde_json::json!({ "nope": true })).is_err(),
        "an answer with no roster is an error, not an empty machine"
    );
}

/// One task's tail needs the host's path to be worth anything (#3323).
#[test]
fn the_output_parser_needs_the_host_path() {
    let value =
        serde_json::json!({ "path": "/home/host/.opencrabs/tasks/abc.log", "text": "ok\n" });
    let out = parse_task_output(&value).expect("a tail");
    assert_eq!(out.text, "ok\n");
    assert_eq!(out.path, "/home/host/.opencrabs/tasks/abc.log");
    assert!(
        parse_task_output(&serde_json::json!({ "text": "orphan" })).is_err(),
        "a tail with no host path cannot be named in the detail"
    );
}

/// The strip reads the roster, not this machine's manager (#3323).
///
/// The old body asked `bridge().service.background_manager()` directly, which
/// is why a paired crab's strip was always empty: it answered a question about
/// another machine from the wrong machine.
#[test]
fn the_strip_reads_the_roster() {
    let strip = body(TURNS, "pub(crate) fn running_tasks_label_for(");
    // rustfmt wraps `self.task_rows(session)` across lines; flatten before
    // pinning so the receiver and the call stay one expression.
    let flat: String = strip.chars().filter(|c| !c.is_whitespace()).collect();
    assert!(
        flat.contains("self.task_rows(session)"),
        "every surface has to share one roster"
    );
    assert!(
        !strip.contains("background_manager()"),
        "the strip must not read this process's manager"
    );
}

/// A paired crab's roster is consulted before the local manager (#3323).
#[test]
fn the_roster_comes_before_the_local_manager() {
    let rows = body(TURNS, "pub(crate) fn task_rows(");
    let remote = rows.find("self.remote_task_rows(session)").expect(
        "task_rows has to ask the roster first: a local answer under a paired crab is the bug",
    );
    let local = rows
        .find("background_manager()")
        .expect("the local arm stays");
    assert!(
        remote < local,
        "the roster must win before this machine's manager is asked"
    );
}

/// An open remote task's output is read where the file lives (#3323).
///
/// The local arm is still there for this machine's tasks, but the remote arm
/// comes first and never touches `mgr.output_for`: a manager that does not
/// know the task would answer "nothing", and the detail would mark a live
/// build as ended.
#[test]
fn the_detail_reads_the_output_where_it_lives() {
    let refresh = body(TURNS, "fn refresh_task_detail(");
    let wire = refresh
        .find("self.remote_task_tail(session, task, cx)")
        .expect("the remote arm has to ask the host");
    let local = refresh
        .find("mgr.output_for(")
        .expect("the local arm stays for this machine's tasks");
    assert!(
        wire < local,
        "a remote task must be answered before the local manager sees it"
    );
    assert!(
        refresh.contains("if remote {"),
        "the split has to be explicit: the two files are on different machines"
    );
    assert!(
        refresh.contains("self.remote_task_running(task)"),
        "the host's roster is what says whether the task still runs"
    );
}

/// The roster of the crab that left does not stay on screen (#3323).
#[test]
fn a_swap_drops_the_roster() {
    let clear = body(INSTANCES, "fn clear_crab_stores(");
    for needle in [
        "self.remote_tasks.clear()",
        "self.remote_tasks_at = None",
        "self.remote_task_tails.clear()",
    ] {
        assert!(
            clear.contains(needle),
            "a swap must drop the roster it can no longer vouch for: {needle}"
        );
    }
    // The roster is pinned at both hops: the group hands the caller's roster
    // to the one row builder, and that builder paints the badge from it.
    let rows = body(INSTANCES, "fn remote_group_rows(");
    let rows_flat: String = rows.split_whitespace().collect();
    assert!(
        rows_flat.contains("remote_rail_rows_of(sessions,parents,pinned,closed,selected,&running,"),
        "the group's rows are built from the running roster the caller passes (#3411)"
    );
    let built = body(INSTANCES, "fn remote_rail_rows_of(");
    assert!(
        built.contains("running.get(&s.id)"),
        "the rail badge is painted from that roster (#3411)"
    );
    // The card's builder, shared with the forward picker (#3413), reads it.
    let card = body(INSTANCES, "pub(crate) fn remote_group_card_rows(");
    assert!(
        card.contains("self.remote_rail_running()"),
        "and that roster is the held crab's own read, passed in at assembly"
    );
}

/// A crab that stops answering keeps the roster it last gave (#3323).
#[test]
fn a_failed_read_does_not_blank_the_strip() {
    assert_eq!(
        ROSTER.matches("self.remote_tasks = rows").count(),
        1,
        "exactly one assignment, in the absorb path: a failure must not empty the cache"
    );
    assert!(
        ROSTER.contains("this.remote_tasks_error = Some(line)"),
        "the reason is kept so the card can say why the roster stopped moving"
    );
    let poll = body(ROSTER, "pub(crate) fn poll_remote_tasks(");
    assert!(
        poll.contains("if this.crab_epoch != epoch"),
        "an answer from the crab that just left must not paint"
    );
    let strip = body(TURNS, "fn task_area(");
    assert!(
        strip.contains("could not read the crab's tasks"),
        "a crab that stopped answering is named where its work would have been"
    );
}

/// This side keeps reading its own manager, with no cache in between (#3323).
#[test]
fn the_local_crab_is_not_answered_from_the_cache() {
    let door = body(SOURCE, "pub async fn background_tasks(");
    assert!(
        door.contains("read from its own manager"),
        "the local arm has to refuse instead of borrowing the remote cache"
    );
    let rows = body(ROSTER, "pub(crate) fn remote_task_rows(");
    assert!(
        rows.contains("self.crab.as_remote()?"),
        "the remote roster only answers while a paired crab holds the window"
    );
}

/// The client speaks both methods and never opens what the host names (#3323).
///
/// The roster and the tail travel as JSON-RPC through the one authenticated
/// door every remote read already uses. The tail's path is the HOST's file: a
/// local read would answer "no such file" about a log that exists on the other
/// machine and is still being written, which is exactly the lie this issue is
/// about.
#[test]
fn the_client_asks_and_never_opens() {
    let running = body(CLIENT, "pub async fn running_tasks(");
    assert!(
        running.contains(r#""tasks/running""#) && running.contains("parse_running_tasks("),
        "the roster call names the method the host routes and parses its answer"
    );
    let output = body(CLIENT, "pub async fn task_output(");
    assert!(
        output.contains(r#""tasks/output""#) && output.contains("parse_task_output("),
        "the tail call carries the session and task pair the host needs"
    );
    for arm in [&running, &output] {
        assert!(
            !arm.contains("std::fs::") && !arm.contains("read_to_string"),
            "the window may name a host path in the detail modal, never open it here"
        );
        assert!(
            arm.contains("call("),
            "both reads go through the one authenticated door, not a side channel"
        );
    }
}
