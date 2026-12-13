//! #3437: the manual and the token report are rungs, and the window's copy
//! carries the chords the window answers.
//!
//! Two halves, pinned where they live. The ladder half reads `candidates`
//! directly, because a rung only surfaces when the one ahead is dismissed or
//! gated off, and the claim is about the whole ladder, not about one winner.
//! The rewrite half reads `gui_line` as a function: the chord prefix is
//! derived at the window, and the terminal copy must stay chord-free where
//! ctrl+h deletes a word.

use crate::ui_core::hints::{
    Hint, HintState, SIDEBAR_TIP_TURNS, candidates, dismissible, gui_hint, gui_line,
};

#[test]
fn the_manual_is_a_rung_where_the_sidebar_is_taught() {
    let state = HintState {
        turns: SIDEBAR_TIP_TURNS,
        ..HintState::default()
    };
    let rung = candidates(&state)
        .into_iter()
        .find(|hint| hint.id == "help-door")
        .expect("the manual has a rung of its own where the first map is taught");
    assert_eq!(
        rung.command, "/help",
        "the rung names the door every surface answers"
    );
    // The terminal copy is slash-only: there ctrl+h deletes a word, and a
    // line teaching a chord that erases the reader's sentence bounces.
    assert!(
        rung.text.contains("/help"),
        "the terminal copy names the door it answers: {}",
        rung.text
    );
    assert!(
        !rung.text.contains("ctrl+h"),
        "the terminal copy never names a chord the terminal bounces: {}",
        rung.text
    );
    assert!(
        dismissible(rung.id),
        "the manual is advice, so it can be hidden like the map beside it"
    );
}

#[test]
fn the_window_rung_carries_the_chord_the_window_answers() {
    // The first map hides, the manual rides in behind it, and the window's
    // copy prefixes the chord it declares (help_keys.rs).
    let state = HintState {
        turns: SIDEBAR_TIP_TURNS,
        dismissed: vec!["sidebar".to_string()],
        ..HintState::default()
    };
    let window = gui_hint(&state).expect("the manual takes the row");
    assert_eq!(window.id, "help-door");
    assert!(
        window.text.contains("ctrl-h or /help"),
        "the window's copy names both doors, chord first: {}",
        window.text
    );

    // The rewrite is derived, not duplicated: the shared rung keeps its
    // sentence, and the window prefixes its door.
    let shared = candidates(&state)
        .into_iter()
        .find(|hint| hint.id == "help-door")
        .expect("the shared rung is still there");
    assert_eq!(
        window.text,
        format!("ctrl-h or {}", shared.text),
        "the window's copy is the shared sentence with its chord prefixed"
    );
}

#[test]
fn the_token_report_rung_carries_the_window_chord_too() {
    let usage = Hint {
        id: "usage",
        text: "/usage shows where the tokens went".to_string(),
        command: "/usage",
    };
    let line = gui_line(&usage);
    assert!(
        line.contains("ctrl-shift-u or /usage"),
        "the window's copy names both doors, chord first: {line}"
    );

    // A rung the window has no chord for keeps the shared sentence: the
    // rewrite is only for the two doors the window answers both ways.
    let plain = Hint {
        id: "fresh-start",
        text: "/new starts clean".to_string(),
        command: "/new",
    };
    assert_eq!(gui_line(&plain), plain.text, "no chord, no rewrite");
}

#[test]
fn the_usage_rung_arrives_when_the_conversation_is_long() {
    let state = HintState {
        turns: 20,
        ..HintState::default()
    };
    let rung = candidates(&state)
        .into_iter()
        .find(|hint| hint.id == "usage")
        .expect("a long session earns the token report");
    assert_eq!(rung.command, "/usage");
    assert!(
        !rung.text.contains("ctrl-shift-u"),
        "the terminal copy stays slash-only: {}",
        rung.text
    );
}
