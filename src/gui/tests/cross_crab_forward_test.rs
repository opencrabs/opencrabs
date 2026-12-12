//! Forward from one crab to another (#3413).
//!
//! The picker listed the source's own crab only (#3412): this machine's
//! sessions for a local row, the held crab's for a remote one. With paired
//! crabs it now lists every crab's sessions, grouped like the rail (this
//! machine first, then each paired crab in the store's order), and the query
//! narrows across all of them. Picking a session on another crab takes that
//! crab, the rail pick's own move, and stages the quote in the field that
//! sends there. Nothing is written on either side until the user sends.
//!
//! A pairing that may not send is not a destination at all. A crab that is
//! down, or whose list could not be read, keeps its group in the picker,
//! greyed, with no rows.
//!
//! The rules are pure functions and are asserted directly. The wiring needs a
//! live window, so it is read from source like the other remote parity pins.

use std::collections::{HashMap, HashSet};

use crate::dashboard_instances::{RemoteState, remote_rail_rows_of};
use crate::dashboard_messages::{
    FORWARD_PICKER_ROWS, ForwardGroup, forward_flat, forward_host_of, forward_narrow,
    forward_rail_targets, paired_forward_group,
};
use opencrabs::db::models::Session;
use opencrabs::remote::instance_store::KnownInstance;
use uuid::Uuid;

const MESSAGES: &str = include_str!("../dashboard_messages.rs");
const INSTANCES: &str = include_str!("../dashboard_instances.rs");
const RAIL: &str = include_str!("../dashboard_rail.rs");

/// The body of the item that starts at `signature`, up to the nearest item
/// after it.
fn fn_body<'a>(source: &'a str, signature: &str) -> &'a str {
    let start = source
        .find(signature)
        .unwrap_or_else(|| panic!("{signature} is not in the source"));
    let rest = source.get(start..).expect("find lands on a char boundary");
    let end = [
        "\n    fn ",
        "\n    pub(crate) fn ",
        "\n    pub fn ",
        "\nfn ",
        "\npub(crate) fn ",
    ]
    .iter()
    .filter_map(|marker| rest.get(1..)?.find(marker))
    .min()
    .map(|i| i + 1)
    .unwrap_or(rest.len());
    rest.get(..end).expect("a marker starts on a char boundary")
}

/// The source with its whitespace collapsed, so a pin survives rustfmt
/// writing a call across lines.
fn flat(source: &str) -> String {
    source.split_whitespace().collect()
}

/// Where `needle` sits in `hay`, or a panic that names what is missing.
fn at(hay: &str, needle: &str) -> usize {
    hay.find(needle)
        .unwrap_or_else(|| panic!("`{needle}` is not in: {hay}"))
}

fn session(title: &str) -> Session {
    Session::new(Some(title.to_string()), None, None)
}

/// A paired crab's page: a chat with one topic, a closed chat, and a plain
/// one. Returned with the ids in that order.
fn page() -> (Vec<Session>, HashMap<Uuid, Uuid>, [Uuid; 4]) {
    let chat = session("chat");
    let topic = session("topic");
    let closed = session("closed");
    let plain = session("plain");
    let ids = [chat.id, topic.id, closed.id, plain.id];
    let parents = HashMap::from([(topic.id, chat.id)]);
    (vec![chat, topic, closed, plain], parents, ids)
}

/// The page as the rail builds it, with `closed` closed on the host.
fn rail_rows(
    sessions: &[Session],
    parents: &HashMap<Uuid, Uuid>,
    closed: Uuid,
) -> Vec<crate::rail_view::RailRow> {
    remote_rail_rows_of(
        sessions,
        parents,
        &HashSet::new(),
        &HashSet::from([closed]),
        None,
        &HashMap::new(),
        &HashMap::new(),
    )
}

fn group(host: Option<&str>, rows: &[(Uuid, &str)]) -> ForwardGroup {
    ForwardGroup {
        host: host.map(str::to_string),
        label: host.unwrap_or("this crab").to_string().into(),
        notice: None,
        rows: rows.iter().map(|(id, t)| (*id, t.to_string())).collect(),
    }
}

fn pairing(scopes: Option<&[&str]>) -> KnownInstance {
    KnownInstance {
        host_id: "bb".into(),
        label: "BB".into(),
        url: "http://bb.local:18790".into(),
        token: "ocpair_x".into(),
        added_at: 0,
        last_ok: 0,
        glyph: None,
        scopes: scopes.map(|s| s.iter().map(|g| g.to_string()).collect()),
    }
}

// ── the rows a crab offers ────────────────────────────────────────────────

/// A crab's rail rows as destinations: every open card and the topics it
/// carries as chips, in the rail's order. A card the host closed refuses
/// turns, so it is not offered.
#[test]
fn a_crabs_rail_rows_are_its_destinations() {
    let (sessions, parents, [chat, topic, closed, plain]) = page();
    let targets = forward_rail_targets(rail_rows(&sessions, &parents, closed));
    let ids: Vec<Uuid> = targets.iter().map(|(id, _)| *id).collect();
    assert_eq!(ids, vec![chat, topic, plain], "{targets:?}");
    assert_eq!(targets[0].1, "chat");
    assert_eq!(targets[1].1, "topic", "a chip keeps its own name");
}

/// A paired crab that answered lists its rows under its own name.
#[test]
fn a_paired_crab_that_answered_lists_its_sessions() {
    let (sessions, parents, [chat, topic, closed, plain]) = page();
    let group = paired_forward_group(
        "bb".into(),
        "BB".into(),
        true,
        false,
        Some(RemoteState::Ready(sessions, parents)),
        |s, p| rail_rows(s, p, closed),
    )
    .expect("a pairing that may send is a destination");
    assert_eq!(group.host.as_deref(), Some("bb"));
    assert_eq!(group.label.to_string(), "BB");
    assert_eq!(group.notice, None);
    let ids: Vec<Uuid> = group.rows.iter().map(|(id, _)| *id).collect();
    assert_eq!(ids, vec![chat, topic, plain]);
}

/// A pairing that may not send is absent: its sessions could never take the
/// quote, so offering them would end in a refusal at send time.
#[test]
fn a_read_only_pairing_is_not_a_destination() {
    let (sessions, parents, _) = page();
    let group = paired_forward_group(
        "bb".into(),
        "BB".into(),
        false,
        false,
        Some(RemoteState::Ready(sessions, parents)),
        |_, _| panic!("a read-only crab's rows are never built"),
    );
    assert_eq!(group, None);
}

/// A crab that is down, refused the list, or has not answered yet keeps its
/// group, greyed, with no rows: the reader sees the crab and why it offers
/// nothing, rather than a crab that silently vanished.
#[test]
fn an_unreachable_crab_shows_its_group_with_no_rows() {
    let (sessions, parents, _) = page();
    let cases = [
        ("down", true, Some(RemoteState::Ready(sessions, parents))),
        ("refused", false, Some(RemoteState::Failed("401".into()))),
        ("loading", false, Some(RemoteState::Loading)),
        ("never asked", false, None),
    ];
    for (case, down, state) in cases {
        let group = paired_forward_group("bb".into(), "BB".into(), true, down, state, |_, _| {
            panic!("{case}: an unreachable crab's rows are never built")
        })
        .unwrap_or_else(|| panic!("{case}: the group is still drawn"));
        assert!(group.rows.is_empty(), "{case}: no rows");
        assert!(group.notice.is_some(), "{case}: the group says why");
    }
}

/// The pairing's grant: `a2a:send` is what a staged forward needs to leave.
/// An unknown grant (a pairing stored before scopes were kept) answers yes,
/// like `may_manage`: the host stays the gate.
#[test]
fn a_pairing_may_send_only_with_the_send_scope() {
    assert!(pairing(None).may_send());
    assert!(pairing(Some(&["a2a:read", "a2a:send"][..])).may_send());
    assert!(!pairing(Some(&["a2a:read"][..])).may_send());
}

// ── the query and the pick ────────────────────────────────────────────────

/// The query narrows every group at once, by name or id prefix, and the
/// groups keep their order: this machine first, then the paired crabs.
#[test]
fn the_query_narrows_across_every_crab() {
    let (a, b, c, d) = (
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
    );
    let groups = vec![
        group(None, &[(a, "Deploy notes"), (b, "lunch")]),
        group(Some("bb"), &[(c, "deploy on bb")]),
        group(Some("i7"), &[(d, "music")]),
    ];
    let narrowed = forward_narrow(groups.clone(), "DEPLOY");
    let hosts: Vec<Option<&str>> = narrowed.iter().map(|g| g.host.as_deref()).collect();
    assert_eq!(
        hosts,
        vec![None, Some("bb"), Some("i7")],
        "every crab keeps its group while the query runs"
    );
    assert_eq!(
        forward_flat(&narrowed),
        vec![
            (a, "Deploy notes".to_string()),
            (c, "deploy on bb".to_string()),
        ]
    );
    let by_id = forward_narrow(groups.clone(), &d.to_string()[..8]);
    assert_eq!(forward_flat(&by_id), vec![(d, "music".to_string())]);
    assert_eq!(
        forward_flat(&forward_narrow(groups.clone(), "  ")),
        forward_flat(&groups),
        "an empty query narrows nothing"
    );
}

/// The cursor walks the rows the picker draws and nothing else: each crab
/// shows the head of its own match, and the list the arrows, Enter and the
/// first pick read is cut to the same heads, for this machine and a paired
/// crab alike. A row past a crab's cap used to be walkable but never drawn.
#[test]
fn the_cursor_walks_only_the_rows_the_picker_draws() {
    let many = |n: usize| -> Vec<(Uuid, String)> {
        (0..n)
            .map(|i| (Uuid::new_v4(), format!("chat {i}")))
            .collect()
    };
    let (here, there) = (many(FORWARD_PICKER_ROWS + 3), many(FORWARD_PICKER_ROWS + 2));
    let groups = vec![
        ForwardGroup {
            host: None,
            label: "this crab".into(),
            notice: None,
            rows: here.clone(),
        },
        ForwardGroup {
            host: Some("bb".into()),
            label: "BB".into(),
            notice: None,
            rows: there.clone(),
        },
    ];
    for query in ["", "chat"] {
        let drawn = forward_narrow(groups.clone(), query);
        for group in &drawn {
            assert_eq!(
                group.rows.len(),
                FORWARD_PICKER_ROWS,
                "{query:?}: each crab keeps only the rows it draws"
            );
        }
        let walk: Vec<(Uuid, String)> = here[..FORWARD_PICKER_ROWS]
            .iter()
            .chain(&there[..FORWARD_PICKER_ROWS])
            .cloned()
            .collect();
        assert_eq!(
            forward_flat(&drawn),
            walk,
            "{query:?}: the walk is the drawn heads, in order"
        );
    }
    // The picker draws every row of the narrowed groups, no second cap of
    // its own, so what it paints and what the cursor walks are one list.
    let picker = flat(fn_body(MESSAGES, "pub(crate) fn forward_picker("));
    assert!(picker.contains("forgroupin&groups{"), "{picker}");
    assert!(
        !picker.contains(".take(FORWARD_PICKER_ROWS)"),
        "the cap lives in the narrowing alone: {picker}"
    );
    let step = flat(fn_body(MESSAGES, "pub(crate) fn forward_step("));
    assert!(step.contains("self.forward_destinations()"), "{step}");
}

/// The pick names its crab: this machine's row, a paired crab's, or none.
#[test]
fn the_pick_resolves_the_crab_it_lands_on() {
    let (a, c) = (Uuid::new_v4(), Uuid::new_v4());
    let groups = vec![
        group(None, &[(a, "here")]),
        group(Some("bb"), &[(c, "there")]),
    ];
    assert_eq!(forward_host_of(&groups, a), Some(None));
    assert_eq!(forward_host_of(&groups, c), Some(Some("bb".to_string())));
    assert_eq!(forward_host_of(&groups, Uuid::new_v4()), None);
}

// ── the wiring ────────────────────────────────────────────────────────────

/// The groups: this machine first, from its own list on this machine or the
/// still the rail keeps while a paired crab holds the window; then each
/// paired crab, from the list its rail card reads, with the card's own rows.
/// The source row's conversation and closed sessions are never offered.
#[test]
fn the_picker_groups_every_crabs_sessions() {
    let from = flat(fn_body(MESSAGES, "fn forward_groups_from("));
    let local = at(&from, "self.sessions.ordered()");
    let still = at(&from, "self.local_rail_snapshot.clone()");
    let paired = at(&from, "self.instances.entries()");
    assert!(
        local < paired && still < paired,
        "this machine comes first: {from}"
    );
    for needle in [
        "entry.known.may_send()",
        "Health::Down{..}",
        "self.remote_group_state(&host)",
        "self.remote_group_card_rows(&host,sessions,parents)",
        "paired_forward_group(",
        "*id!=source&&!self.sessions.is_closed(*id)",
    ] {
        assert!(from.contains(needle), "`{needle}`: {from}");
    }
    let dest = flat(fn_body(MESSAGES, "pub(crate) fn forward_destinations("));
    assert!(
        dest.contains("forward_flat(&self.forward_groups())"),
        "{dest}"
    );
    let groups = flat(fn_body(MESSAGES, "pub(crate) fn forward_groups("));
    assert!(groups.contains("forward_narrow("), "{groups}");
}

/// The rail card and the picker read a paired crab's rows through one
/// builder, so the picker lists exactly what the card shows.
#[test]
fn the_rail_card_and_the_picker_share_one_row_builder() {
    let card = flat(fn_body(INSTANCES, "pub(crate) fn remote_group_card_rows("));
    assert!(
        card.contains(
            "self.remote_group_rows(host,sessions,parents,&pinned,&closed,selected,running)"
        ),
        "{card}"
    );
    assert!(card.contains("self.remote_rail_running()"), "{card}");
    assert!(
        flat(RAIL).contains("self.remote_group_card_rows(&host,&sessions,&parents)"),
        "the rail's card is built by the same call"
    );
}

/// Opening the picker asks every reachable paired crab for its list, the
/// fetch an unfolded rail card makes, once and only then.
#[test]
fn opening_the_picker_asks_the_paired_crabs_for_their_lists() {
    let open = flat(fn_body(MESSAGES, "pub(crate) fn forward_open("));
    assert!(open.contains("self.forward_fetch_groups(cx);"), "{open}");
    let fetch = flat(fn_body(MESSAGES, "fn forward_fetch_groups("));
    assert!(
        fetch.contains("self.remote_group_ensure_fetch(&host,cx);"),
        "{fetch}"
    );
    assert!(!fetch.contains("timer"), "one ask, no polling: {fetch}");
}

/// A pick on another crab takes that crab first, the way a rail pick does,
/// then lands through the same two halves #3412 has: the remote half for a
/// paired crab's session, the local open for this machine's.
#[test]
fn a_pick_on_another_crab_takes_that_crab_first() {
    let into = flat(fn_body(MESSAGES, "pub(crate) fn forward_into("));
    let host = at(
        &into,
        "forward_host_of(&self.forward_groups_from(source),target)",
    );
    let switch = at(&into, "self.crab_switch(host.as_deref(),cx);");
    let refused = at(&into, "ifself.crab.host_id()!=host.as_deref(){return;}");
    let remote = at(
        &into,
        "ifhost.is_some(){self.forward_into_remote(target,rows,cx);return;}",
    );
    let local = at(&into, "open_picked_in_focused_pane(target,true,cx)");
    assert!(
        host < switch && switch < refused && refused < remote && remote < local,
        "resolve the crab, take it, then stage on its side: {into}"
    );
}

/// The picker draws the groups, each under its crab's name, and a group with
/// a notice greyed and without rows.
#[test]
fn the_picker_draws_each_crabs_group() {
    let picker = flat(fn_body(MESSAGES, "pub(crate) fn forward_picker("));
    assert!(
        picker.contains("letgroups=self.forward_groups();"),
        "{picker}"
    );
    assert!(picker.contains("group.notice"), "{picker}");
    assert!(picker.contains("forward-group-"), "{picker}");
}
