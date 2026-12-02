//! The settings modal's paste sanitizer (#2878).
//!
//! The credential fields mask what they hold, one bullet per character, so a
//! control character pasted from a terminal would enter the buffer
//! invisibly, and a later commit would write a key the config reader then
//! trims or rejects. The sanitizer drops every control character and keeps
//! the rest, spaces included.

use crate::dashboard_settings::sanitize_paste;

/// An ordinary key paste reaches the buffer untouched.
#[test]
fn a_plain_paste_passes_through_unchanged() {
    assert_eq!(sanitize_paste("sk-ant-api03-abc123"), "sk-ant-api03-abc123");
    assert_eq!(sanitize_paste(""), "");
}

/// The control characters a copied line carries never reach the buffer.
#[test]
fn control_characters_are_dropped() {
    // A copied terminal line carries its newline, and a key pasted from a
    // note can carry carriage returns from CRLF text.
    assert_eq!(sanitize_paste("key\n"), "key");
    assert_eq!(sanitize_paste("key\r\n"), "key");
    assert_eq!(sanitize_paste("\t\x00\x1b"), "");
    assert_eq!(sanitize_paste("ab\u{7}cd"), "abcd");
}

/// Unicode and inner spaces survive: only the control characters are the
/// sanitizer's business, and the emptiness check is the commit path's.
#[test]
fn unicode_and_spaces_survive() {
    assert_eq!(sanitize_paste("sãoção key ✅"), "sãoção key ✅");
    assert_eq!(sanitize_paste(" a b "), " a b ");
}
