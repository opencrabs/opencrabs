//! The modal shell pins its header and footer and lets only the body
//! shrink (#3432). Read off the source because layout can only be
//! dispatched in a live window; each of these is a line a later edit
//! could drop, and dropping them lets a long body squeeze the command
//! footer out of the card.

#[test]
fn body_shrinks_and_header_footer_are_pinned() {
    let src = include_str!("../modal_shell.rs");
    assert!(
        src.contains(".flex_1()\n                .min_h_0()"),
        "only the body shrinks"
    );
    assert!(
        src.contains(".overflow_hidden()"),
        "a long body clips instead of overflowing"
    );
    let pinned = src.matches(".flex_none()").count();
    assert!(
        pinned >= 2,
        "header and footer must be flex_none, found {pinned}"
    );
}
