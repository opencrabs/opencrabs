//! Tests for `tui::render::plan_widget::truncate_plan_title`, the
//! char-boundary-safe header title truncation.
//!
//! Regression context: the plan checklist header used to byte-slice the
//! title (`&plan.title[..max_title_len - 1]`), which panicked the GUI the
//! moment the cut index landed inside a multi-byte character. Adolfo hit it
//! on 2026-12-17 with a Cyrillic plan title:
//! "byte index 95 is not a char boundary; it is inside 'о' (bytes 94..96)".

use crate::tui::render::plan_widget::truncate_plan_title;

#[test]
fn cyrillic_cut_inside_multibyte_does_not_panic() {
    // 49 Cyrillic chars x 2 bytes = 98 bytes. Budget 96 cuts at byte 95,
    // which lands inside the 48th char (bytes 94..96). The old raw slice
    // panicked exactly here; the fix snaps the cut down to byte 94.
    let title = "а".repeat(49);
    let got = truncate_plan_title(&title, 96);
    assert_eq!(got, format!("{}…", "а".repeat(47)));
}

#[test]
fn ascii_title_truncates_at_budget() {
    let got = truncate_plan_title("abcdefghij", 6);
    assert_eq!(got, "abcde…");
}

#[test]
fn title_within_budget_untouched() {
    let got = truncate_plan_title("short plan", 40);
    assert_eq!(got, "short plan");
    assert!(!got.ends_with('…'));
}

#[test]
fn tiny_budget_returns_title_untouched() {
    // max_title_len <= 3 keeps the old guard: no truncation, no panic.
    let got = truncate_plan_title("абвгд", 3);
    assert_eq!(got, "абвгд");
}

#[test]
fn emoji_cut_snaps_to_char_boundary() {
    // 4-byte chars. Budget 9 cuts at byte 8, a valid boundary after the
    // second emoji; the old slice would panic on any odd byte cut.
    let title = "🦀".repeat(10); // 40 bytes
    let got = truncate_plan_title(&title, 9);
    assert_eq!(got, format!("{}…", "🦀".repeat(2)));
}
