//! The window's crab switch, pinned where it is written (#3250, part of
//! #3210).
//!
//! The window has no headless harness, so these read its source. Each test
//! names a class of regression the reference branch hit in use, not a line:
//!
//! - a store the window reads at boot that a swap does not read again draws
//!   the old crab's state under the new crab (the topics stood flat under the
//!   old crab's parents);
//! - a swap that does not leave the open conversation first sends from a
//!   composer that names a session the new crab never had;
//! - a switch method that nothing in the window calls is a wire that silently
//!   went missing (the event stream shipped with no caller).

use std::fs;
use std::path::{Path, PathBuf};

const APP: &str = include_str!("../gui/app.rs");
const INSTANCES: &str = include_str!("../gui/dashboard_instances.rs");
const RAIL: &str = include_str!("../gui/dashboard_rail.rs");
const SESSIONS: &str = include_str!("../gui/dashboard_sessions.rs");
const TOPICS: &str = include_str!("../gui/dashboard_topics.rs");
const SWITCH: &str = include_str!("../ui_core/crab_source.rs");

/// Boot reads that are not per-crab stores the rail draws: the live ids only
/// decide which conversation the launch opens.
const BOOT_ONLY: &[&str] = &["live_session_ids"];

/// The body of one method, from its signature to the next item at the same
/// indent.
fn fn_body<'a>(source: &'a str, signature: &str) -> &'a str {
    let (_, rest) = source
        .split_once(signature)
        .unwrap_or_else(|| panic!("`{signature}` is not in the source"));
    let end = ["\n    fn ", "\n    pub(crate) fn ", "\n    pub fn "]
        .iter()
        .filter_map(|marker| rest.find(marker))
        .min()
        .unwrap_or(rest.len());
    rest.get(..end).unwrap_or(rest)
}

fn at(body: &str, needle: &str) -> usize {
    body.find(needle)
        .unwrap_or_else(|| panic!("`{needle}` is not where it should be"))
}

/// Every `sessions::load_*` the window runs at boot is read again on a swap,
/// through the refreshers the swap calls, and the usage view with them.
#[test]
fn a_swap_rereads_every_per_crab_store_the_window_reads_at_boot() {
    let mut boot: Vec<&str> = APP
        .split("sessions::load_")
        .skip(1)
        .filter_map(|rest| rest.split('(').next())
        .filter(|name| name.chars().all(|c| c.is_ascii_lowercase() || c == '_'))
        .filter(|name| !BOOT_ONLY.contains(name))
        .collect();
    boot.sort_unstable();
    boot.dedup();
    for expected in ["sessions", "favorites", "topics", "closed", "topic_parents"] {
        assert!(
            boot.contains(&expected),
            "the boot reads `{expected}`, or this walk lost its way"
        );
    }

    let switch = fn_body(INSTANCES, "pub(crate) fn crab_switch(");
    for refresh in [
        "self.refresh_rail(cx);",
        "self.refresh_topic_state(cx);",
        "self.reload_usage(cx);",
    ] {
        assert!(switch.contains(refresh), "a swap must run `{refresh}`");
    }
    let rereads = [
        fn_body(RAIL, "pub(crate) fn refresh_rail("),
        fn_body(SESSIONS, "pub(crate) fn refresh_favorites("),
        fn_body(TOPICS, "pub(crate) fn refresh_topic_state("),
    ]
    .concat();
    assert!(
        fn_body(RAIL, "pub(crate) fn refresh_rail(").contains("this.refresh_favorites(cx);"),
        "the rail's refresh brings the pins along"
    );
    for name in boot {
        assert!(
            rereads.contains(&format!("sessions::load_{name}(")),
            "`sessions::load_{name}` is read at boot and never again on a swap"
        );
    }
    assert!(
        APP.contains("load_view(")
            && fn_body(INSTANCES, "pub(crate) fn reload_usage(").contains("load_view("),
        "the usage view is read at boot and again on a swap"
    );
}

/// The old crab's stores are dropped before the new crab's reads go out, so a
/// slow or failed read never groups the new rows under the old parents.
#[test]
fn a_swap_drops_the_old_crabs_stores_before_reading_the_new_ones() {
    let switch = fn_body(INSTANCES, "pub(crate) fn crab_switch(");
    let cleared = at(switch, "self.clear_crab_stores();");
    assert!(cleared < at(switch, "self.refresh_rail(cx);"));
    let clear = fn_body(INSTANCES, "fn clear_crab_stores(");
    for store in [
        "self.sessions.items.clear();",
        "self.sessions.favorites.clear();",
        "self.sessions.topics.clear();",
        "self.sessions.parents.clear();",
        "self.sessions.closed.clear();",
        "self.sessions.topic_icons.clear();",
        "self.sessions.topic_titles.clear();",
        "self.sessions.previews.clear();",
        "self.refresh_icon_images();",
    ] {
        assert!(clear.contains(store), "a swap must run `{store}`");
    }
}

/// A read that went out for the crab the window has left is dropped on
/// arrival: each per-crab refresher takes the epoch before it spawns and
/// compares it when the answer lands, and a remote crab never gets this
/// machine's stores.
#[test]
fn a_read_for_the_crab_the_window_left_is_dropped() {
    let switch = fn_body(INSTANCES, "pub(crate) fn crab_switch(");
    assert!(
        at(switch, "self.crab = target;")
            < at(switch, "self.crab_epoch = self.crab_epoch.wrapping_add(1);")
    );
    for (name, body, guard) in [
        (
            "refresh_rail",
            fn_body(RAIL, "pub(crate) fn refresh_rail("),
            "if self.crab.as_remote().is_some() {",
        ),
        (
            "refresh_favorites",
            fn_body(SESSIONS, "pub(crate) fn refresh_favorites("),
            "if self.crab.as_remote().is_some() {",
        ),
        (
            "refresh_topic_state",
            fn_body(TOPICS, "pub(crate) fn refresh_topic_state("),
            // #3317: the topics refresher answers a paired crab from the
            // host's own readback, so its guard is the remote branch itself.
            "if let Some(remote) = self.crab.as_remote().cloned() {",
        ),
    ] {
        assert!(
            body.contains("let epoch = self.crab_epoch;")
                && body.contains("if this.crab_epoch != epoch {"),
            "`{name}` must drop an answer for a crab the window has left"
        );
        assert!(
            at(body, guard) < at(body, "cx.spawn("),
            "`{name}` decides the source before it spawns the read"
        );
    }
}

/// The conversation on screen is left while the window still holds its crab:
/// a running turn is parked under its session, the draft is filed there, and
/// the transcript and the composer's session are cleared.
#[test]
fn a_swap_leaves_the_open_conversation_before_taking_the_new_crab() {
    let switch = fn_body(INSTANCES, "pub(crate) fn crab_switch(");
    assert!(
        at(switch, "self.leave_conversation_for_swap(cx);") < at(switch, "self.crab = target;"),
        "the conversation is left while the window still holds its crab"
    );
    let leave = fn_body(INSTANCES, "fn leave_conversation_for_swap(");
    for step in [
        "self.stashed.insert(from, std::mem::take(&mut self.turn));",
        "self.composer.drafts.store(from, draft);",
        "self.set_chat_session(None);",
        "self.sync_composer_session(cx);",
        "self.chat_state.transcript.rows = Vec::new();",
        "self.chat_state.transcript.turns = Vec::new();",
    ] {
        assert!(leave.contains(step), "a swap must run `{step}`");
    }
    assert!(
        switch.contains("self.remote_watch = None;"),
        "the event stream of the conversation left goes with it"
    );
}

/// Forgetting the crab the window holds goes home first.
#[test]
fn forgetting_the_crab_the_window_holds_goes_home_first() {
    let forget = fn_body(INSTANCES, "pub(crate) fn instance_remove(");
    assert!(
        at(forget, "self.crab_switch(None, cx);") < at(forget, "store.remove(host_id)"),
        "the swap home runs before the pairing is dropped"
    );
}

/// Every door into a crab goes through the switch: a pick, the menu's
/// "abrir", a fresh pairing, closing the view and the keyboard step.
#[test]
fn every_way_into_a_crab_goes_through_the_switch() {
    for (door, needle) in [
        (
            "pub(crate) fn instance_open(",
            "self.crab_switch(Some(host_id), cx);",
        ),
        (
            "pub(crate) fn instance_clear(",
            "self.crab_switch(None, cx);",
        ),
        (
            "pub(crate) fn instance_disconnect(",
            "self.crab_switch(None, cx);",
        ),
        (
            "pub(crate) fn crab_list_pick(",
            "self.crab_switch(to.as_deref(), cx);",
        ),
    ] {
        assert!(
            fn_body(INSTANCES, door).contains(needle),
            "`{door}` must take its crab through the switch"
        );
    }
    let pair = fn_body(INSTANCES, "pub(crate) fn instance_pair_submit(");
    assert!(pair.contains("this.crab_switch(Some(&paired.host_id), cx);"));
    let keys = include_str!("../gui/dashboard_keys.rs");
    assert!(keys.contains("self.crab_switch(Some(&host_id), cx);"));
}

fn gui_sources() -> String {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/gui");
    let mut text = String::new();
    let mut stack: Vec<PathBuf> = vec![dir];
    while let Some(dir) = stack.pop() {
        for entry in fs::read_dir(&dir).unwrap_or_else(|e| panic!("cannot read {dir:?}: {e}")) {
            let path = entry.expect("a directory entry").path();
            if path.is_dir() {
                // The window's own tests quote source; a quote is not a caller.
                if path.file_name().is_some_and(|n| n == "tests") {
                    continue;
                }
                stack.push(path);
            } else if path.extension().is_some_and(|e| e == "rs") {
                text.push_str(&fs::read_to_string(&path).expect("a window source"));
            }
        }
    }
    text
}

/// Every method of the switch has a caller in the window. A method nothing
/// calls is how the event stream went missing on the reference branch: it
/// shipped, compiled, and no conversation ever opened it.
#[test]
fn every_switch_method_has_a_caller_in_the_window() {
    let window = gui_sources();
    let methods: Vec<&str> = SWITCH
        .lines()
        .filter_map(|line| {
            line.strip_prefix("    pub fn ")
                .or_else(|| line.strip_prefix("    pub async fn "))
        })
        .filter_map(|rest| rest.split(['(', '<']).next())
        .collect();
    assert!(
        methods.len() >= 15,
        "the walk found {} methods: {methods:?}",
        methods.len()
    );
    for name in methods {
        assert!(
            window.contains(&format!(".{name}(")) || window.contains(&format!("::{name}(")),
            "`CrabSource`/`RemoteCrab::{name}` has no caller in the window"
        );
    }
}
