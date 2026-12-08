//! Tests for the spoken-block repair pass (#3344).
//!
//! The request itself needs a provider, so what is pinned here is the decision
//! and the splice. A repair that ran when a block already existed would pay for
//! a second call on every voice turn, and one that spliced badly would put a
//! marker on screen.

use crate::brain::agent::service::spoken_block::{extract_block, needs_repair, with_block};

#[test]
fn a_reply_with_a_block_needs_no_repair() {
    let answer = "Report body.\n\n<<SPOKEN:It is done and landed.>>";
    assert!(!needs_repair(answer));
}

#[test]
fn a_reply_without_a_block_needs_repair() {
    assert!(needs_repair("Report body with no block at all."));
}

#[test]
fn an_empty_reply_never_asks_for_a_block() {
    assert!(!needs_repair("   \n\n "));
}

#[test]
fn a_repair_without_a_block_is_dropped() {
    assert_eq!(extract_block("Sorry, here is the summary in prose."), None);
    assert_eq!(extract_block("<<SPOKEN:never closed"), None);
}

#[test]
fn the_spliced_block_survives_the_shared_parse() {
    use crate::channels::voice::spoken::{split, visible};
    let repaired = with_block("Report body.", "It is done and landed.");
    assert_eq!(
        split(&repaired).1.as_deref(),
        Some("It is done and landed.")
    );
    assert!(visible(&repaired).contains("Report body."));
    assert!(!visible(&repaired).contains("SPOKEN"));
}
