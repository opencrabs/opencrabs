//! The chat screen has no header: the session name leads the footer, as in the
//! TUI footer (#2365). The other screens keep their title above the body. The
//! window has no headless harness, so these checks read source.

const GUI_MAIN: &str = concat!(
    include_str!("../gui/main.rs"),
    include_str!("../gui/app.rs"),
    include_str!("../gui/dashboard_render.rs"),
    include_str!("../gui/dashboard_state.rs"),
    include_str!("../gui/composer_chrome.rs"),
);

#[test]
fn the_header_is_left_off_the_chat_screen() {
    assert!(
        GUI_MAIN
            .contains("if self.screen != Screen::Chat {\n            right = right.child(chrome);"),
        "the header is attached only to the non-chat screens"
    );
}

#[test]
fn the_footer_identity_starts_with_the_session_name() {
    // The lazy fallback is the form clippy's `or_fun_call` requires, so the pin
    // follows the call that exists instead of its older eager spelling (#2779).
    // It still fails if the identity stops leading with the session name.
    assert!(
        GUI_MAIN.contains("self.session_title().unwrap_or_else(|| \"chat\".to_string()),"),
        "the identity row puts the session name first"
    );
    // The identity is the `footer_parts` call now, no longer a format
    // string: the session title is the first argument and the model the
    // second, so the row keeps name-then-status (#3290). The provider keeps
    // its paint in /models, where the full pair lives.
    // The row is the composer chrome's since #3365, and the title is bound
    // first because a paired crab names its own session; the call still reads
    // name, then model.
    assert!(
        GUI_MAIN.contains("footer_parts(&title, &model, &cwd, &branch)"),
        "the identity keeps name-then-status"
    );
}
