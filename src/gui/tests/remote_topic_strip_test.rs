//! A paired crab's conversation draws the topic strip the chat draws (#3408).
//!
//! The rail hung a host topic off its parent as a chip (#3393), and the
//! panel the chip opened drew no strip at all: the family was visible on the
//! rail and nowhere in the conversation it belonged to. The panel now builds
//! the strip through the chat's own `topic_tabs` and `topic_strip`, fed by
//! the host family the rail already reads, on the edge the chat's strip is
//! saved on. A tab opens the host session through the remote open path, and
//! the menu a tab opens runs every verb on the host: View info reads the
//! host's `session/topic-info` and Close topic writes its `session/close`
//! (#3410), so the only refusal left is a host write without `a2a:manage`.
//!
//! The family and the refusals are plain data and are tested as such; the
//! paint is pinned as text, because the window has no headless harness.

use std::collections::HashMap;

use crate::sessions::{
    CLOSED_TOPIC_NOTICE, ChatMenuKind, REMOTE_NEEDS_MANAGE, SessionsState, chat_menu_refusal,
};
use opencrabs::ui_core::topic_bar::{Family, family};
use uuid::Uuid;

/// The body of `fn <name>(`, up to the next item at the same indent.
fn fn_body<'a>(source: &'a str, signature: &str) -> &'a str {
    let start = source
        .find(signature)
        .unwrap_or_else(|| panic!("{signature} is in the source"));
    let rest = source.get(start..).expect("find lands on a char boundary");
    let end = [
        "\n    fn ",
        "\n    pub(crate) fn ",
        "\n    pub fn ",
        "\nfn ",
        "\npub(crate) fn ",
        "\npub fn ",
    ]
    .iter()
    .filter_map(|marker| rest.get(1..)?.find(marker))
    .min()
    .map_or(rest.len(), |i| i + 1);
    rest.get(..end).expect("a marker starts on a char boundary")
}

/// The source with its whitespace gone, so a pin does not depend on how
/// rustfmt wraps a chain.
fn dense(source: &str) -> String {
    source.chars().filter(|c| !c.is_whitespace()).collect()
}

/// A chat with two topics, in list order, and a plain chat.
fn host() -> (Vec<Uuid>, HashMap<Uuid, Uuid>, [Uuid; 4]) {
    let (chat, first, second, plain) = (
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
    );
    let parents = HashMap::from([(first, chat), (second, chat)]);
    (
        vec![chat, first, plain, second],
        parents,
        [chat, first, second, plain],
    )
}

#[test]
fn a_host_topic_and_its_parent_read_one_family() {
    let (listed, parents, [chat, first, second, plain]) = host();
    let expected = Family {
        root: chat,
        topics: vec![first, second],
    };
    assert_eq!(
        family(chat, listed.iter().copied(), &parents),
        expected,
        "the parent's family is its topics, in the order the host listed them"
    );
    assert_eq!(
        family(second, listed.iter().copied(), &parents),
        expected,
        "a topic reads the same family as its parent"
    );
    let lone = family(plain, listed.iter().copied(), &parents);
    assert_eq!(lone.root, plain);
    assert!(lone.topics.is_empty(), "a plain chat has no family to draw");
    // An older host names no parent: no strip, the flat rail it always had.
    assert!(
        family(first, listed.iter().copied(), &HashMap::new())
            .topics
            .is_empty()
    );
}

#[test]
fn the_chat_strip_reads_its_family_through_the_same_rule() {
    // One rule for both crabs: the chat's strip used to walk its own parent
    // map inline, so a second copy for the host would have been the drift.
    let topics = include_str!("../dashboard_topics.rs");
    let tabs = fn_body(topics, "pub(crate) fn topic_tabs(");
    assert!(
        tabs.contains("self.topic_family(surface)"),
        "the strip reads its family in one place: {tabs}"
    );
    let source = fn_body(topics, "pub(crate) fn topic_family(");
    assert_eq!(
        source.matches("topic_bar::family(").count(),
        2,
        "both crabs' families are the shared rule"
    );
    assert!(
        source.contains("RemoteState::Ready("),
        "a paired crab's family is the host's list and parent map (#3393)"
    );
}

#[test]
fn the_remote_panel_draws_the_chat_strip_on_the_chat_edge() {
    let instances = include_str!("../dashboard_instances.rs");
    let leaf = dense(fn_body(instances, "pub(crate) fn remote_leaf_element("));
    assert!(
        leaf.contains("self.topic_tabs(TopicSurface::Remote"),
        "the tabs are the chat's own builder"
    );
    assert!(
        leaf.contains("topic_strip("),
        "the row is the chat's own strip"
    );
    assert!(
        leaf.contains("self.topic_edge"),
        "on the edge the chat's strip is saved on"
    );
    assert!(
        leaf.contains("this.cycle_topic_edge(cx)"),
        "and its leading control moves that same edge"
    );
    let view = include_str!("../remote_panel.rs");
    let signature = dense(fn_body(view, "pub(crate) fn view("));
    assert!(
        signature.contains("topics:Option<(topic_tabs::Edge,AnyElement)>"),
        "the panel places the strip it is handed"
    );
    // No second painter: a tab cell or a strip drawn here would be the
    // drift the shared builder exists to prevent.
    for painter in [
        "topic-tab-",
        "topic-strip-tabs-",
        "fn topic_tab(",
        "fn topic_strip(",
    ] {
        assert!(
            !view.contains(painter),
            "the panel must not draw a topic row itself ({painter})"
        );
    }
}

#[test]
fn a_remote_tab_opens_the_host_session() {
    let topics = include_str!("../dashboard_topics.rs");
    let tabs = fn_body(topics, "pub(crate) fn topic_tabs(");
    let remote = tabs
        .split("TopicSurface::Remote { leaf, .. } =>")
        .nth(1)
        .expect("the click has a remote arm");
    assert!(
        remote.contains("this.open_remote_session_by_id(id, cx)"),
        "a host tab is a fetch on the host, never a local open"
    );
    assert!(
        remote.contains("this.focus_remote_leaf("),
        "a parked pane's tab takes the caret first, like its buttons"
    );
}

/// View info and Close topic run on the host (#3410). They were greyed with
/// "topic info reads this machine's ledger" and "closing a topic writes this
/// machine's ledger"; the host now answers the panel over
/// `session/topic-info`, a look like `session/topics` that any pairing may
/// take, and writes the closed flag over `session/close` behind
/// `a2a:manage`, like every other host write.
#[test]
fn the_chat_menu_runs_info_and_close_on_the_host() {
    let kinds = [
        ChatMenuKind::NewTopic,
        ChatMenuKind::ViewInfo,
        ChatMenuKind::Edit,
        ChatMenuKind::CloseTopic,
        ChatMenuKind::Delete,
    ];
    for kind in kinds {
        assert_eq!(
            chat_menu_refusal(kind, false, false),
            None,
            "the local chat runs every verb ({kind:?})"
        );
    }
    for manage in [true, false] {
        assert_eq!(
            chat_menu_refusal(ChatMenuKind::ViewInfo, true, manage),
            None,
            "the info panel is a read on the host, manage {manage}"
        );
    }
    for kind in [
        ChatMenuKind::NewTopic,
        ChatMenuKind::Edit,
        ChatMenuKind::CloseTopic,
        ChatMenuKind::Delete,
    ] {
        assert_eq!(
            chat_menu_refusal(kind, true, true),
            None,
            "{kind:?} runs on the host"
        );
        assert_eq!(
            chat_menu_refusal(kind, true, false),
            Some(REMOTE_NEEDS_MANAGE),
            "{kind:?} is a host write"
        );
    }
    let topics = include_str!("../dashboard_topics.rs");
    let menu = fn_body(topics, "pub(crate) fn chat_menu(");
    assert!(menu.contains("chat_menu_refusal("));
    assert!(
        menu.contains("menu_item_refused("),
        "a refused verb stays on the card with its reason"
    );
}

/// The two verbs the menu wires run on the crab on screen (#3410): the info
/// panel is read and the closed flag written through the crab switch, so a
/// paired crab's topic is the host's, never this machine's ledger under the
/// host's id. The closed set is read back the way it already was, from the
/// host's `session/topics` (#3315).
#[test]
fn info_and_close_go_through_the_crab_on_screen() {
    let sessions = include_str!("../dashboard_sessions.rs");
    let info = dense(fn_body(sessions, "pub(crate) fn open_topic_info("));
    assert!(
        info.contains("letcrab=self.crab();")
            && info.contains("sessions::load_topic_info(crab,id)"),
        "the panel reads the crab on screen: {info}"
    );
    let close = dense(fn_body(sessions, "pub(crate) fn toggle_closed_topic("));
    assert!(
        close.contains("letcrab=self.crab();")
            && close.contains("sessions::set_closed(crab,id,!closed)")
            && close.contains("this.refresh_topic_state(cx)"),
        "the flag is written on the crab on screen and read back from it: {close}"
    );
    let helpers = include_str!("../sessions.rs");
    for signature in ["pub async fn load_topic_info(", "pub async fn set_closed("] {
        // Up to the function's own closing brace: `fn_body` stops at the next
        // `pub fn`, and an `async fn` is not one.
        let body = helpers
            .split(signature)
            .nth(1)
            .and_then(|rest| rest.split("\n}\n").next())
            .map(dense)
            .unwrap_or_else(|| panic!("{signature} is in the source"));
        assert!(
            body.contains("crab:CrabSource") && body.contains("crab.run("),
            "`{signature}` goes through the crab switch: {body}"
        );
    }
}

#[test]
fn the_chat_strip_never_draws_over_a_paired_crab() {
    // The window's strip reads the chat leaf's family. With a crab open the
    // stores are the host's and the column is the crab's panel, so a side
    // strip from the chat would sit beside a conversation it does not name.
    let render = dense(include_str!("../dashboard_render.rs"));
    assert!(
        render.contains(
            "&&!split_draws_its_own&&!self.instance_remote_open()&&(self.open_chat_topics_on()||is_topic)"
        ),
        "the chat's strip steps aside for the crab's"
    );
    assert!(render.contains("self.topic_tabs(TopicSurface::Window,cx)"));
}

/// A closed topic refuses new turns through one gate (#2305, #3410): the
/// topic on screen is closed, the line says why; open, or no session at all,
/// the send goes.
#[test]
fn a_closed_topic_refuses_a_send_and_an_open_one_does_not() {
    let (closed, open) = (Uuid::new_v4(), Uuid::new_v4());
    let mut state = SessionsState::default();
    state.closed.insert(closed);
    assert_eq!(
        state.closed_send_refusal(Some(closed)),
        Some(CLOSED_TOPIC_NOTICE),
        "a closed topic names why the send did not go"
    );
    assert_eq!(state.closed_send_refusal(Some(open)), None);
    assert_eq!(
        state.closed_send_refusal(None),
        None,
        "with nothing on screen there is no topic to be closed"
    );
}

/// A paired crab's composer runs the chat's closed-topic gate (#3410). Close
/// topic wrote `closed_at` on the host and the panel kept sending into the
/// topic, because only the local composer read the closed set. Both sends
/// now ask the same `closed_send_refusal`, after the command read (a command
/// is not a turn) and before anything leaves or queues.
#[test]
fn both_composers_refuse_a_closed_topic_through_one_gate() {
    let turns = dense(fn_body(
        include_str!("../dashboard_turns.rs"),
        "pub(crate) fn send_message_showing(",
    ));
    assert!(
        turns.contains("self.sessions.closed_send_refusal(self.chat_state.session())"),
        "the chat's composer reads the shared gate: {turns}"
    );
    let remote = dense(fn_body(
        include_str!("../dashboard_instances.rs"),
        "pub(crate) fn send_remote_text(",
    ));
    let gate = remote
        .find("self.sessions.closed_send_refusal(on_screen)")
        .unwrap_or_else(|| panic!("the crab's composer reads the shared gate: {remote}"));
    let command = remote
        .find("commands::parse_command(&text)")
        .expect("the remote send reads a command");
    assert!(command < gate, "a command still runs from a closed topic");
    for later in [
        "self.remote_new_then_send(",
        "agent_bridge::queue_push(",
        ".send_turn(",
    ] {
        let at = remote
            .find(later)
            .unwrap_or_else(|| panic!("{later} is in the remote send"));
        assert!(gate < at, "the gate runs before {later}");
    }
}
