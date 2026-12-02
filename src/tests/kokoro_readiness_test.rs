//! Guards the Kokoro readiness rule from #3261.
//!
//! The model files on disk are only half of a working install. A venv left
//! behind by a crashed setup can import nothing, so every entry point has to
//! gate on the package as well as the weights. A model-only check let the
//! download report success while every preview died on a missing module.

const KOKORO_READY_SITES: &[(&str, &str)] = &[
    (
        "gui download worker",
        include_str!("../gui/dashboard_config.rs"),
    ),
    ("gui voice rows", include_str!("../gui/onboard.rs")),
    (
        "tui wizard load",
        include_str!("../tui/onboarding/wizard.rs"),
    ),
    (
        "tui voice rows",
        include_str!("../tui/onboarding/voice.rs"),
    ),
    ("tui download action", include_str!("../tui/app/dialogs.rs")),
];

#[test]
fn every_kokoro_entry_point_gates_on_the_package() {
    let engine = include_str!("../channels/voice/kokoro_tts.rs");
    assert!(
        engine.contains("pub fn kokoro_venv_ready() -> bool"),
        "the venv check has to include the import"
    );
    assert!(
        engine.contains("pub fn kokoro_ready() -> bool"),
        "readiness is the model plus the package"
    );
    assert!(
        engine.contains("installed but is not importable"),
        "a pip run that cannot import has to fail setup, not report success"
    );

    for (name, source) in KOKORO_READY_SITES {
        assert!(
            source.contains("kokoro_ready"),
            "{name} still decides Kokoro is ready from the model files alone"
        );
    }
}

#[test]
fn the_stale_venv_guard_never_comes_back() {
    for (name, source) in KOKORO_READY_SITES {
        assert!(
            !source.contains("if !kokoro_venv_exists()"),
            "{name} skips setup on an empty venv again"
        );
        assert!(
            !source.contains("if !crate::channels::voice::kokoro_tts::kokoro_venv_exists()"),
            "{name} skips setup on an empty venv again"
        );
    }
}
