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
    state_for(session, rows, std::collections::HashMap::new())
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
            reactions: Vec::new(),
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

/// One remote turn that ran one tool, the way the host stores it: the ledger
/// in the assistant row's content, the call count stamped beside it, and the
/// prompt size of the turn's final call (#3381).
fn a_turn_with_one_tool() -> Vec<RemoteMessage> {
    vec![
        RemoteMessage {
            id: String::from("8b0c3f5e-1d0a-4a39-9d43-6a3f5f6f0a01"),
            role: String::from("user"),
            content: String::from("quanto disco tenho?"),
            created_at: 1_760_000_000,
            ..Default::default()
        },
        RemoteMessage {
            id: String::from("8b0c3f5e-1d0a-4a39-9d43-6a3f5f6f0a02"),
            role: String::from("assistant"),
            content: String::from(
                "\n<!-- tools-v2: [{\"d\":\"bash: df -h\",\"s\":true,\"o\":\"/dev/sda1 40G\"}] -->\n\nTens 40G livres.",
            ),
            created_at: 1_760_000_001,
            tool_calls: Some(1),
            duration_secs: Some(4),
            ctx_window: Some(200_000),
            input_tokens: Some(33_000),
            ..Default::default()
        },
    ]
}

/// The tool a remote turn ran is a row of its card, the way it is locally:
/// the host's ledger survives the wire and the conversion, and the transcript
/// turns it into the same `Tools` block a local turn folds (#3381).
#[test]
fn a_remote_turn_carries_the_tool_it_ran() {
    let state = built(&a_turn_with_one_tool());
    let calls: Vec<&transcript::ToolCall> = state
        .turns
        .iter()
        .flat_map(|t| t.blocks.iter())
        .filter_map(|b| match b {
            transcript::Block::Tools { calls } => Some(calls.iter()),
            _ => None,
        })
        .flatten()
        .collect();
    assert_eq!(calls.len(), 1, "the turn's call is not a row");
    assert_eq!(calls[0].description, "bash: df -h");
}

/// A tail read must not close what the reader opened (#3381).
///
/// The remote panel replaced its whole transcript state on every tail read,
/// and a turn the far side is running is re-read every other follow tick. The
/// fold the reader opened (a settled card, or the live card's chevron) lived
/// in that state, so it snapped shut before the tool rows inside it could be
/// read: the card said `1 tool call` and never showed which. The local chat
/// installs fresh rows and keeps the folds; the remote one has to do the same.
#[test]
fn a_tail_read_keeps_the_folds_the_reader_opened() {
    let mut state = built(&a_turn_with_one_tool());
    let anchor = state
        .newest_anchor()
        .expect("the turn has an anchor")
        .to_string();
    state.toggle_turn(&anchor);
    state.live_expanded = true;

    crate::remote_panel::install(&mut state, built(&a_turn_with_one_tool()));

    assert!(
        state.expanded.contains(&anchor),
        "the settled card the reader opened closed on a tail read"
    );
    assert!(
        state.live_expanded,
        "the live card the reader opened closed on a tail read"
    );
    assert_eq!(state.rows.len(), 2, "the fresh rows were not installed");
}

/// The remote gauge is the host's prompt size, not the session's spend
/// (#3381). It read `session/facts`' `tokenCount`, which is the session's
/// cumulative token bill (`update_stats` adds every turn's total to it), so a
/// live card said `396K/200K 198%` beside a settled card that said `33K`. The
/// local gauge reads the provider's last prompt size: the live `TokenCount`
/// while a turn runs, and the newest answer's `input_tokens` once it settled.
#[test]
fn the_remote_gauge_reads_the_prompt_size_not_the_session_spend() {
    let state = built(&a_turn_with_one_tool());
    assert_eq!(
        crate::remote_panel::ctx_used(&state.rows, None),
        Some(33_000),
        "a settled session reads the prompt size its newest answer stamped"
    );
    assert_eq!(
        crate::remote_panel::ctx_used(&state.rows, Some(41_000)),
        Some(41_000),
        "a running turn reads the prompt size the host just reported"
    );
    assert_eq!(crate::remote_panel::ctx_used(&[], None), None);

    let source = include_str!("../dashboard_instances.rs");
    let (_, frame) = source
        .split_once("let frame = RemotePanelFrame {")
        .expect("the remote panel's frame is built");
    let (frame, _) = frame.split_once("};").expect("the frame closes");
    let (_, gauge) = frame
        .split_once("ctx_used:")
        .expect("the frame carries the gauge");
    assert!(
        !gauge.contains("token_count"),
        "the gauge reads the session's spend again: {gauge}"
    );
}

/// The live card opens on a click, the way the local one does (#3381). The
/// remote hooks handed the transcript no live click, so the chevron drew and
/// did nothing, and the tool rows a running remote turn had already reported
/// stayed behind it. The host's `TokenCount` is folded too: it is the live
/// gauge's only honest source while the turn runs.
#[test]
fn the_remote_live_card_opens_and_its_gauge_follows_the_stream() {
    let panel = include_str!("../remote_panel.rs");
    assert!(
        !panel.contains("live_click: None,"),
        "the remote live card has no click, so its tool rows never open"
    );
    let source = include_str!("../dashboard_instances.rs");
    assert!(
        source.contains("t.state.live_expanded = !t.state.live_expanded;"),
        "the remote panel mints the live card's click"
    );
    assert!(
        source.contains("ProgressEvent::TokenCount("),
        "the remote stream's prompt size is folded for the live gauge"
    );
}
