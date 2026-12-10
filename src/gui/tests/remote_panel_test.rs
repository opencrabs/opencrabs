//! Tests for the remote panel's conversion (`crate::remote_panel`).
//!
//! The panel has no painter of its own: it hands the window's transcript the
//! rows it fetched. So the only thing worth testing here is the conversion,
//! because every rule the two views share is applied to the rows *after* they
//! are converted. A row that arrives without its measured columns draws a card
//! with no fold block and no footer while sharing a renderer with the local
//! chat, and that drift is invisible until the two are side by side (Daniel,
//! 21 Nov 2026: "a UI nao parece ser a mesma").

use crate::remote_panel::state_for;
use crate::transcript;
use opencrabs::remote::instance_client::RemoteMessage;
use opencrabs::ui_core::crab_source::message_from_remote;

const SID: &str = "fd3fdf11-58bb-4414-b499-6dd1dc2203a9";

/// The road a fetched remote row takes: the switch converts it, the panel
/// builds the state from the converted rows.
fn built(rows: &[RemoteMessage]) -> transcript::TranscriptState {
    let session = uuid::Uuid::parse_str(SID).expect("the fixture id is a UUID");
    let rows = rows
        .iter()
        .enumerate()
        .map(|(i, m)| message_from_remote(session, i, m))
        .collect();
    state_for(session, rows)
}

fn message(role: &str, content: &str) -> RemoteMessage {
    RemoteMessage {
        id: String::from("m1"),
        role: role.to_string(),
        content: content.to_string(),
        created_at: 1_760_000_000,
        ..Default::default()
    }
}

fn drawn(state: &transcript::TranscriptState) -> Vec<(String, String)> {
    state
        .turns
        .iter()
        .flat_map(|t| t.blocks.iter())
        .filter_map(|b| match b {
            transcript::Block::Msg { role, content, .. } => Some((role.clone(), content.clone())),
            _ => None,
        })
        .collect()
}

/// The seed the harness sends itself is scaffolding. It reaches the state
/// (it is a stored row) and must not be painted: `row_blocks` withholds it,
/// which is why going through the transcript is not the same as painting
/// `content`.
#[test]
fn the_seed_the_harness_sent_itself_is_not_painted() {
    let rows = vec![
        message(
            "user",
            "[SYSTEM: Setup just finished. This session runs on the opencrabs provider.]",
        ),
        message("assistant", "Brain's online."),
    ];
    let state = built(&rows);
    assert_eq!(state.rows.len(), 2);
    let painted = drawn(&state);
    assert_eq!(painted.len(), 1, "painted {painted:?}");
    assert_eq!(painted[0].0, "assistant");
}

#[test]
fn a_compaction_marker_is_not_painted() {
    let rows = vec![
        message("user", "[CONTEXT COMPACTION] summary of everything"),
        message("user", "olá"),
        message("assistant", "olá!"),
    ];
    let state = built(&rows);
    let painted = drawn(&state);
    assert_eq!(painted.len(), 2, "painted {painted:?}");
    assert!(!painted.iter().any(|(_, c)| c.contains("COMPACTION")));
}

#[test]
fn reasoning_folds_instead_of_leaking_into_the_answer() {
    let rows = vec![
        message("user", "pergunta"),
        message(
            "assistant",
            "<!-- reasoning -->\nI should think.\n<!-- /reasoning -->\n\nThe answer.",
        ),
    ];
    let state = built(&rows);
    let thinking = state
        .turns
        .iter()
        .flat_map(|t| t.blocks.iter())
        .filter(|b| matches!(b, transcript::Block::Thinking { .. }))
        .count();
    assert_eq!(thinking, 1, "the chain of thought was not folded");
    let answer = drawn(&state)
        .into_iter()
        .filter(|(role, _)| role == "assistant")
        .map(|(_, content)| content)
        .collect::<Vec<_>>()
        .join("\n");
    assert!(answer.contains("The answer."), "got {answer:?}");
    assert!(
        !answer.contains("I should think"),
        "thinking leaked into the answer: {answer:?}"
    );
}

/// The whole road a remote row takes, pinned: wire fields -> `Message` ->
/// the card's footer. The host measures the prompt size and the turn's own
/// rate; nothing on this side can re-derive them, so a conversion that drops
/// them leaves the card permanently footerless.
#[test]
fn a_remote_row_arrives_with_what_the_card_draws() {
    let rows = vec![
        message("user", "pergunta"),
        RemoteMessage {
            id: String::from("a1"),
            role: String::from("assistant"),
            content: String::from("a resposta"),
            created_at: 1_760_000_001,
            thinking: Some(String::from("pensei nisto")),
            tool_calls: Some(3),
            duration_secs: Some(7),
            ctx_window: Some(200_000),
            tokens_per_sec: Some(42.5),
            input_tokens: Some(74_000),
            continuation: false,
        },
    ];
    let state = built(&rows);
    let row = state.rows.last().expect("the answer row");
    assert_eq!(row.thinking.as_deref(), Some("pensei nisto"));
    assert_eq!(row.tool_calls, Some(3));
    let metrics = transcript::TurnMetrics::from_row(&state.rows).expect("a footer");
    assert_eq!(metrics.ctx_used, 74_000);
    assert_eq!(metrics.ctx_max, 200_000);
    assert_eq!(metrics.tps, Some(42.5));
    assert_eq!(metrics.tool_calls, 3);
}

/// Two rows carrying the same unusable id must still be two rows: a shared
/// row id makes one of them unclickable and one fold toggle both.
#[test]
fn a_non_uuid_remote_id_still_gets_a_distinct_row_id() {
    let rows = vec![
        RemoteMessage {
            id: String::from("not-a-uuid"),
            role: String::from("user"),
            content: String::from("um"),
            created_at: 1_760_000_000,
            ..Default::default()
        },
        RemoteMessage {
            id: String::from("not-a-uuid"),
            role: String::from("assistant"),
            content: String::from("dois"),
            created_at: 1_760_000_001,
            ..Default::default()
        },
    ];
    let state = built(&rows);
    assert_ne!(state.rows[0].id, state.rows[1].id);
}

#[test]
fn an_empty_session_paints_nothing_and_does_not_panic() {
    let state = built(&[]);
    assert!(state.turns.is_empty());
    assert!(drawn(&state).is_empty());
}

/// The header's session title takes the row's remaining width and truncates
/// (#3372). It had `min_w_0` alone beside a fixed label, a fixed address and
/// a `flex_1` spacer, so the spacer won the free width, the title shrank to
/// nothing and wrapped one glyph per line. The local header's title is
/// `flex_1` + `min_w_0` + `truncate`; the remote one reads the same way. Read
/// as source text: the banner is a GUI paint a unit test cannot build a
/// window for.
#[test]
fn the_remote_header_title_flexes_and_truncates() {
    let src = include_str!("../remote_panel.rs");
    let (_, title) = src
        .split_once(".when_some(frame.session_title.clone(), |d, title| {")
        .expect("the banner draws the session title");
    let (title, _) = title.split_once("})\n").expect("the title arm closes");
    for call in [".flex_1()", ".min_w_0()", ".truncate()"] {
        assert!(
            title.contains(call),
            "the header title needs {call}, or it gets no width and draws one \
             glyph per line (#3372)"
        );
    }
    // The spacer only stands in when there is no title to take the width: a
    // second `flex_1` beside the title would split the free width with it.
    assert!(
        src.contains(".when(frame.session_title.is_none(), |d| d.child(div().flex_1()))"),
        "the spacer yields the row to the title (#3372)"
    );
}

/// The header asks for a pick only when nothing is picked (#3380). A freshly
/// created topic is open and empty: it has a title and no rows yet, and the
/// header told the reader to choose a session they were already in.
#[test]
fn an_open_empty_session_does_not_ask_for_a_pick() {
    use crate::remote_panel::RemotePanelFrame;
    let open_empty = RemotePanelFrame {
        session_title: Some("test".into()),
        ..Default::default()
    };
    assert!(!open_empty.asks_for_a_pick());
    assert!(RemotePanelFrame::default().asks_for_a_pick());
    let with_notice = RemotePanelFrame {
        notice: Some("a falar com o crab…".into()),
        ..Default::default()
    };
    assert!(
        !with_notice.asks_for_a_pick(),
        "the body's notice already says why there is nothing to read"
    );
}
