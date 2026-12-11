//! The topic grouping a paired peer reads (#3315).
//!
//! The wire must answer the same four stores the local rail fills, and the
//! window must ask the crab on screen instead of bailing to a flat list. The
//! tests here pin the shape and the wiring; the handlers themselves are
//! exercised in `src/a2a/handler/sessions.rs`.

use crate::remote::instance_client::parse_topic_state;

#[test]
fn the_wire_answers_the_stores_the_rail_reads() {
    let topics = ["3f1a2b3c-0000-4000-8000-000000000001"];
    let value = serde_json::json!({
        "topics": topics,
        "parents": [
            {"topic": "3f1a2b3c-0000-4000-8000-000000000001",
             "parent": "3f1a2b3c-0000-4000-8000-000000000002"}
        ],
        "closed": ["3f1a2b3c-0000-4000-8000-000000000003"],
        "icons": [
            {"sessionId": "3f1a2b3c-0000-4000-8000-000000000001", "icon": "topic:dev"}
        ],
        "images": [
            {"stored": "img:crab.png", "dataBase64": "aGVsbG8="}
        ],
    });
    let state = parse_topic_state(&value).expect("a full answer parses");
    assert_eq!(state.topics.len(), 1);
    assert_eq!(
        state.parents,
        vec![(
            uuid::Uuid::parse_str(topics[0]).unwrap(),
            uuid::Uuid::parse_str("3f1a2b3c-0000-4000-8000-000000000002").unwrap()
        )]
    );
    assert_eq!(state.closed.len(), 1);
    assert_eq!(state.icons[0].1, "topic:dev");
    assert_eq!(state.images[0].stored, "img:crab.png");
}

#[test]
fn a_host_without_the_fields_answers_empty_not_broken() {
    // An older build with the scope but not the payload would answer `{}`:
    // a flat rail is the honest fallback, not an error card.
    let state = parse_topic_state(&serde_json::json!({})).expect("an empty answer parses");
    assert!(state.topics.is_empty());
    assert!(state.parents.is_empty());
    assert!(state.closed.is_empty());
    assert!(state.icons.is_empty());
    assert!(state.images.is_empty());
}

#[test]
fn malformed_ids_are_skipped_not_fatal() {
    let value = serde_json::json!({
        "topics": ["not-a-uuid", "3f1a2b3c-0000-4000-8000-000000000001"],
        "icons": [{"sessionId": "not-a-uuid", "icon": "topic:dev"}],
    });
    let state = parse_topic_state(&value).expect("partial rows still parse");
    assert_eq!(state.topics.len(), 1);
    assert!(state.icons.is_empty());
}

#[test]
fn session_topics_is_a_read_method() {
    assert_eq!(
        crate::remote::scopes::scope_for_method("session/topics"),
        Some(crate::remote::scopes::SCOPE_READ),
        "a peer may look at how its rows group; it may not change it"
    );
}

#[test]
fn the_dispatch_routes_the_topic_state() {
    let dispatch = include_str!("../a2a/handler/dispatch.rs");
    assert!(
        dispatch.contains("\"session/topics\""),
        "session/topics must be routed or the client call is a method-not-found"
    );
}

#[test]
fn the_refresh_asks_the_crab_instead_of_bailing() {
    let topics = include_str!("../gui/dashboard_topics.rs");
    // The early return that painted remote rows flat is gone (#3250, #3315).
    assert!(
        !topics.contains("if self.crab.as_remote().is_some() {\n            return;\n        }"),
        "refresh_topic_state must not bail on a remote crab any more"
    );
    assert!(
        topics.contains("crab.topic_state()"),
        "the remote refresh must read the grouping through the crab"
    );
    assert!(
        topics.contains("this.crab_epoch != epoch"),
        "a stale answer for a crab the window left must be dropped"
    );
}

#[test]
fn the_remote_images_fill_the_cache_refresh_does_not_refill_it() {
    let topics = include_str!("../gui/dashboard_topics.rs");
    // refresh_icon_images replaces the map with reads of THIS machine's
    // store, which would wipe the decoded remote bytes (#2790 cache).
    let start = topics
        .find("fn refresh_topic_state")
        .expect("refresh_topic_state exists");
    // Slice only the REMOTE arm: the local arm opens with `let epoch` followed
    // by its `db_path`, and it is the one allowed to refill from this disk.
    let local_start = topics
        .find("let epoch = self.crab_epoch;\n        let db_path")
        .expect("the local arm still opens after the remote one");
    let body = &topics[start..local_start];
    assert!(
        body.contains("as_remote()"),
        "the slice must be the remote arm, not an empty prefix"
    );
    assert!(
        body.contains("this.icon_images = images;"),
        "the remote branch fills the image cache from the wire"
    );
    assert!(
        !body.contains("refresh_icon_images()"),
        "the remote branch must not run the local file-read refill over the decoded bytes"
    );
}

#[test]
fn the_picker_and_the_wire_share_one_icon_resolver() {
    // Both surfaces must refuse the same thing. Before this, the handler
    // carried its own copy of the prefix and the size cap, with a comment
    // saying the two had to be changed together: a comment is not a gate
    // (Prumo), so the copy is gone and the refusal lives in the library both
    // crates link (#3315). The lib unit test proves the guard itself
    // (`icon_store::tests::a_stored_value_names_only_a_bare_filename`).
    let handler = include_str!("../a2a/handler/sessions.rs");
    let gui = include_str!("../gui/topic_icons.rs");
    assert!(
        handler.contains("icon_store::stored_image_path"),
        "the wire must resolve a stored icon with the shared resolver"
    );
    assert!(
        handler.contains("icon_store::MAX_IMAGE_BYTES"),
        "the wire must cap a file at the picker's own limit"
    );
    assert!(
        gui.contains("pub use opencrabs::ui_core::icon_store::")
            && gui.contains("stored_image_path,"),
        "the window must paint from the same resolver, not a second copy"
    );
    assert!(
        !handler.contains("const IMG_PREFIX"),
        "the handler must not keep a second copy of the prefix"
    );
    assert!(
        !handler.contains("name.contains(\"..\")"),
        "the handler must not keep a second traversal check"
    );
}

#[test]
fn the_image_answer_is_bounded_above_the_per_file_cap() {
    // Per-file 5MB with no ceiling on the count is an unbounded response:
    // a host with a couple of hundred icons would build a payload far larger
    // than any transcript page this gateway sends (#3315).
    let handler = include_str!("../a2a/handler/sessions.rs");
    assert!(
        handler.contains("const MAX_IMAGES_BYTES"),
        "the image set needs its own ceiling"
    );
    assert!(
        handler.matches("MAX_IMAGES_BYTES").count() >= 2,
        "a declared ceiling that is never compared to is not a gate"
    );
}

#[test]
fn the_rename_and_the_create_write_the_icon_through_the_crab() {
    // #3376: the icon travels like the title. #3333 kept a paired crab's icon
    // change out of this machine's ledger and reported it as not wired; the
    // host now takes it over `session/icon`, so both arms write through the
    // switch and neither branch keeps a ledger write of its own.
    let topics = include_str!("../gui/dashboard_topics.rs");
    let rename_at = topics
        .find("if let Some(target) = self.topic_rename")
        .expect("the rename branch exists");
    let create_at = topics
        .find("let Some(parent) = self.topic_draft_parent()")
        .expect("the create branch follows the rename branch");
    let create_end = topics
        .find("pub(crate) fn start_group_topics(")
        .expect("the group picker follows the submit");
    for (branch, body) in [
        ("rename", topics.get(rename_at..create_at)),
        ("create", topics.get(create_at..create_end)),
    ] {
        let body = body.expect("the branches start on char boundaries");
        assert!(
            body.contains("sessions::set_session_icon(crab"),
            "the {branch} writes the icon on the crab on screen"
        );
        assert!(
            !body.contains("sessions::set_topic_icon("),
            "the {branch} keeps no ledger write of its own beside the crab's"
        );
        assert!(
            !body.contains("ICON_READ_ONLY_REMOTE"),
            "the {branch} no longer reports a remote icon as unwired"
        );
    }
}

#[test]
fn a_remote_pick_does_not_copy_a_file_into_this_store() {
    let topics = include_str!("../gui/dashboard_topics.rs");
    let start = topics
        .find("pub(crate) fn attach_icon_image(")
        .expect("attach_icon_image exists");
    let end = topics[start..]
        .find("let meta = match std::fs::metadata(&path)")
        .expect("the metadata read follows the guard")
        + start;
    let body = &topics[start..end];
    assert!(
        body.contains("self.crab.as_remote().is_some()"),
        "the picker must refuse before it copies anything"
    );
    assert!(
        body.contains("ICON_READ_ONLY_REMOTE"),
        "and say why, rather than failing silently"
    );
}

#[test]
fn the_local_arm_reads_the_same_repository_calls() {
    let crab_source = include_str!("../ui_core/crab_source.rs");
    for call in [
        "topic_enabled_ids",
        "topic_parents",
        "closed_ids",
        "topic_icons",
    ] {
        assert!(
            crab_source.contains(call),
            "the local topic arm must read {call} like the local loader does"
        );
    }
}
