//! The desktop `/evolve` reload wiring (#3564).
//!
//! exec() replaces the process, so it cannot run inside a test. What is
//! asserted is the seam that triggers it: the progress callback the GUI hands
//! to EvolveTool forwards RestartReady as TurnEvent::EvolveRestart, which the
//! window's drain turns into SelfUpdater::restart_gui_into. The command that
//! restart builds (no args, not the TUI's chat --session) is tested beside it
//! in the library's gui_restart_tests.

use crate::agent_bridge::{EventSink, TurnEvent, evolve_progress};
use opencrabs::brain::agent::ProgressEvent;
use std::path::PathBuf;
use std::sync::mpsc;
use uuid::Uuid;

fn sink() -> (EventSink, mpsc::Receiver<TurnEvent>) {
    mpsc::channel()
}

#[test]
fn restart_ready_becomes_an_in_place_reload_event() {
    let (tx, rx) = sink();
    let progress = evolve_progress(tx);
    let path = PathBuf::from("/opt/opencrabs-gui");
    progress(
        Uuid::new_v4(),
        ProgressEvent::RestartReady {
            status: "Evolved: v0.6.9 -> v0.7.0. Restarting now.".into(),
            binary_path: Some(path.clone()),
        },
    );
    match rx.try_recv() {
        Ok(TurnEvent::EvolveRestart { binary_path }) => assert_eq!(binary_path, Some(path)),
        Ok(_) => panic!("expected EvolveRestart, got another turn event"),
        Err(e) => panic!("RestartReady was not forwarded to the window: {e}"),
    }
}

#[test]
fn a_none_binary_path_still_triggers_the_reload() {
    let (tx, rx) = sink();
    let progress = evolve_progress(tx);
    progress(
        Uuid::new_v4(),
        ProgressEvent::RestartReady {
            status: "Evolved.".into(),
            binary_path: None,
        },
    );
    assert!(matches!(
        rx.try_recv(),
        Ok(TurnEvent::EvolveRestart { binary_path: None })
    ));
}

#[test]
fn intermediate_text_does_not_trigger_a_reload() {
    let (tx, rx) = sink();
    let progress = evolve_progress(tx);
    progress(
        Uuid::new_v4(),
        ProgressEvent::IntermediateText {
            text: "Downloading...".into(),
            reasoning: None,
        },
    );
    assert!(
        rx.try_recv().is_err(),
        "only RestartReady may trigger an in-place reload"
    );
}
