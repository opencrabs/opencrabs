//! The wire shape of a session's live events (#3246): every
//! `ProgressEvent` a turn can emit, and every `Event` around it, comes back
//! from JSON as the same value. A variant that cannot cross the wire would
//! vanish from a remote surface without an error, so the fixture names
//! every variant and a new one does not compile until it is listed here.

use std::path::PathBuf;
use std::time::Duration;

use uuid::Uuid;

use crate::brain::agent::ProgressEvent;
use crate::brain::tools::suggest_options::{SuggestionItem, SuggestionStyle};
use crate::remote::events::Event;

fn every_progress_event() -> Vec<ProgressEvent> {
    let all = vec![
        ProgressEvent::Thinking,
        ProgressEvent::ToolStarted {
            tool_name: "bash".into(),
            tool_input: serde_json::json!({"command": "ls"}),
            tool_call_id: "call_1".into(),
        },
        ProgressEvent::ToolCompleted {
            tool_name: "bash".into(),
            tool_input: serde_json::json!({"command": "ls"}),
            success: true,
            summary: "3 files".into(),
            tool_call_id: "call_1".into(),
        },
        ProgressEvent::DetachedTaskStarted {
            task_id: "t1".into(),
            label: "cargo test".into(),
        },
        ProgressEvent::DetachedTaskFinished {
            task_id: "t1".into(),
            label: "cargo test".into(),
            success: false,
            elapsed_secs: 12.5,
        },
        ProgressEvent::IntermediateText {
            text: "looking".into(),
            reasoning: Some("why".into()),
        },
        ProgressEvent::QueuedUserMessage {
            text: "also this".into(),
        },
        ProgressEvent::StreamingChunk {
            text: "olá, 世界".into(),
        },
        ProgressEvent::Compacting {
            usage_pct: 70.0,
            predicted: None,
        },
        ProgressEvent::CompactionSummary {
            summary: "shorter".into(),
            before_pct: 81.25,
            after_pct: 12.5,
            elapsed: Duration::new(3, 250_000_000),
        },
        ProgressEvent::BuildLine("Compiling foo v1.0".into()),
        ProgressEvent::RestartReady {
            status: "built".into(),
            // `/fixtures/`, not `/tmp/`: the windows-footgun scan reads a
            // POSIX temp literal as live.
            binary_path: Some(PathBuf::from("/fixtures/opencrabs")),
        },
        ProgressEvent::RestartReady {
            status: "evolved".into(),
            binary_path: None,
        },
        ProgressEvent::TokenCount(4096),
        ProgressEvent::ReasoningChunk { text: "hmm".into() },
        ProgressEvent::SelfHealingAlert {
            message: "config recovered".into(),
        },
        ProgressEvent::StripStreamedContent {
            bytes: 42,
            reason: "refusal preamble".into(),
        },
        ProgressEvent::ProviderSwitched {
            from_name: "a".into(),
            from_model: "a-1".into(),
            to_name: "b".into(),
            to_model: "b-1".into(),
            reason: "rate limited".into(),
        },
        ProgressEvent::RetryAttempt {
            attempt: 2,
            max: 5,
            reason: "stream dropped".into(),
        },
        ProgressEvent::SuggestedOptions(vec![SuggestionItem::new(
            "run the tests",
            SuggestionStyle::default(),
        )]),
        ProgressEvent::PlanCompleted {
            title: "ship it".into(),
            tasks: 4,
        },
    ];
    // No wildcard: a variant added to `ProgressEvent` stops this from
    // compiling until the fixture above carries it.
    for event in &all {
        match event {
            ProgressEvent::Thinking
            | ProgressEvent::ToolStarted { .. }
            | ProgressEvent::ToolCompleted { .. }
            | ProgressEvent::DetachedTaskStarted { .. }
            | ProgressEvent::DetachedTaskFinished { .. }
            | ProgressEvent::IntermediateText { .. }
            | ProgressEvent::QueuedUserMessage { .. }
            | ProgressEvent::StreamingChunk { .. }
            | ProgressEvent::Compacting { .. }
            | ProgressEvent::CompactionSummary { .. }
            | ProgressEvent::BuildLine(_)
            | ProgressEvent::RestartReady { .. }
            | ProgressEvent::TokenCount(_)
            | ProgressEvent::ReasoningChunk { .. }
            | ProgressEvent::SelfHealingAlert { .. }
            | ProgressEvent::StripStreamedContent { .. }
            | ProgressEvent::ProviderSwitched { .. }
            | ProgressEvent::RetryAttempt { .. }
            | ProgressEvent::SuggestedOptions(_)
            | ProgressEvent::PlanCompleted { .. } => {}
        }
    }
    all
}

#[test]
fn every_progress_event_survives_the_wire() {
    for progress in every_progress_event() {
        let json = serde_json::to_string(&progress).expect("encode");
        let back: ProgressEvent = serde_json::from_str(&json).expect("decode");
        assert_eq!(back, progress, "{json}");
    }
}

#[test]
fn every_turn_event_survives_the_wire() {
    let session_id = Uuid::new_v4();
    for progress in every_progress_event() {
        let event = Event::Turn {
            session_id,
            progress,
        };
        let json = serde_json::to_string(&event).expect("encode");
        let back: Event = serde_json::from_str(&json).expect("decode");
        assert_eq!(back, event, "{json}");
        assert_eq!(back.session_id(), session_id);
    }
}

#[test]
fn a_duration_travels_as_secs_and_nanos() {
    let json = serde_json::to_value(ProgressEvent::Compacting {
        usage_pct: 50.0,
        predicted: Some(Duration::new(2, 5)),
    })
    .expect("encode");
    assert_eq!(
        json,
        serde_json::json!({
            "kind": "compacting",
            "data": {"usage_pct": 50.0, "predicted": {"secs": 2, "nanos": 5}}
        })
    );
}

#[test]
fn every_session_event_survives_the_wire_and_names_its_session() {
    let id = Uuid::new_v4();
    let all = [
        Event::TurnDone { session_id: id },
        Event::TurnFailed {
            session_id: id,
            message: "provider: timeout".into(),
        },
        Event::TurnCancelled { session_id: id },
        Event::TranscriptChanged { session_id: id },
    ];
    for event in all {
        let json = serde_json::to_string(&event).expect("encode");
        let back: Event = serde_json::from_str(&json).expect("decode");
        assert_eq!(back, event, "{json}");
        assert_eq!(back.session_id(), id, "{json}");
    }
}
