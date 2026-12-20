//! The numbered jump's modifier split (#3515).
//!
//! The window handler needs a live GPUI window to fire, so the wiring rules
//! read its source while the list arithmetic runs against the shared pure
//! resolver both frontends use.

use crate::dashboard_source::DASHBOARD;
use opencrabs::ui_core::numbered_jump as jump;
use uuid::Uuid;

fn on_key() -> &'static str {
    let start = DASHBOARD
        .find("pub(crate) fn on_key(")
        .expect("the window key handler");
    let rest = &DASHBOARD[start..];
    let end = rest
        .find("\n        // ctrl+f is the rail's find field")
        .expect("the numbered jump block ends before the rail find chord");
    &rest[..end]
}

fn session_rows() -> Vec<Uuid> {
    (0..10).map(|i| Uuid::from_u128(i as u128)).collect()
}

#[test]
fn the_window_passes_shift_into_the_shared_resolver() {
    let keys = on_key();
    assert!(
        keys.contains("jump::resolve_chord("),
        "the window resolves number chords through the shared core"
    );
    assert!(
        keys.contains("ev.keystroke.modifiers.shift"),
        "the shift bit is what picks sessions over topics"
    );
    let old_scope = ["scope", "_for"].concat();
    assert!(
        !keys.contains(old_scope.as_str()),
        "screen context no longer picks the numbered-jump target"
    );
}

#[test]
fn a_plain_chord_with_topics_uses_the_topic_branch_and_never_the_session_door() {
    let keys = on_key();
    let topics = keys
        .find("jump::JumpScope::Topics =>")
        .expect("the topic branch");
    let sessions = keys[topics..]
        .find("jump::JumpScope::Sessions =>")
        .map(|at| topics + at)
        .expect("the session branch");
    let topic_branch = &keys[topics..sessions];
    assert!(
        topic_branch.contains("self.open_session(target, cx);"),
        "the plain chord opens the topic target in place"
    );
    assert!(
        !topic_branch.contains("open_picked_in_focused_pane"),
        "the plain chord never takes the session-list door"
    );
}

#[test]
fn a_plain_chord_without_topics_is_claimed_and_inert() {
    let keys = on_key();
    assert!(
        keys.contains(
            "let has_topics = root.is_some_and(|root| self.sessions.has_live_topics(root));"
        ),
        "the window asks whether the open family has live topics"
    );
    assert!(
        keys.contains("let topic_ids: Vec<Uuid> = if has_topics {"),
        "topic ids are only built when the bar exists"
    );
    let empty = keys
        .find("} else {\n                Vec::new()\n            };")
        .expect("a family without topics resolves an empty topic list");
    let rows = keys
        .find("let row_ids = self.sessions.painted_row_ids();")
        .expect("the shifted chord's rows");
    assert!(
        empty < rows,
        "the no-topics empty list is fixed before the session rows are read"
    );

    let chord = jump::resolve_chord(true, false, false, '1').expect("plain chord");
    assert_eq!(chord.scope, jump::JumpScope::Topics);
    assert_eq!(
        jump::resolve_target(chord.scope, chord.position, &[], &session_rows()),
        None,
        "an empty topic bar gives the plain chord no target"
    );
}

#[test]
fn a_shifted_chord_uses_the_painted_session_rows() {
    let keys = on_key();
    assert!(
        keys.contains("let row_ids = self.sessions.painted_row_ids();"),
        "session jumps use the same painted order as the rail"
    );
    let sessions = keys
        .find("jump::JumpScope::Sessions =>")
        .expect("the session branch");
    let session_branch = &keys[sessions..];
    assert!(
        session_branch.contains("self.sessions.cursor = Some(target);"),
        "the rail cursor follows the shifted jump"
    );
    assert!(
        session_branch.contains("self.open_picked_in_focused_pane(target, true, cx);"),
        "the shifted chord opens the row through the rail's commit path"
    );
}

#[test]
fn the_core_split_covers_plain_topics_shifted_sessions_zero_and_past_the_end() {
    let root = Uuid::from_u128(100);
    let topic = Uuid::from_u128(101);
    let topics = vec![root, topic];
    let rows = session_rows();

    let plain = jump::resolve_chord(true, false, false, '2').expect("plain chord");
    assert_eq!(plain.scope, jump::JumpScope::Topics);
    assert_eq!(
        jump::resolve_target(plain.scope, plain.position, &topics, &rows),
        Some(topic),
        "plain 2 opens the first topic after All"
    );

    let shifted = jump::resolve_chord(true, false, true, '2').expect("shifted chord");
    assert_eq!(shifted.scope, jump::JumpScope::Sessions);
    assert_eq!(
        jump::resolve_target(shifted.scope, shifted.position, &topics, &rows),
        Some(rows[1]),
        "shift 2 opens the second painted session row even with topics present"
    );

    for shift in [false, true] {
        let zero = jump::resolve_chord(false, true, shift, '0').expect("zero chord");
        assert_eq!(zero.position, 10, "zero is position ten");
    }
    let past = jump::resolve_chord(true, false, true, '0').expect("shifted zero");
    assert_eq!(
        jump::resolve_target(past.scope, past.position, &topics, &rows[..2]),
        None,
        "a position past the painted rows opens nothing"
    );
}
