//! Tests for voice/text_cleanup.rs.
//!
//! Cleaning runs for every TTS provider, so these must build without the
//! `local-tts` feature; that gate is what hid them from the coverage build.

use crate::channels::voice::text_cleanup::clean_for_tts;

#[test]
fn clean_for_tts_strips_markdown() {
    let input = "**Hello** *world*! Check `this_code` out.";
    let cleaned = clean_for_tts(input);
    assert_eq!(cleaned, "Hello world! Check this_code out.");
}

#[test]
fn clean_for_tts_keeps_code_block_content() {
    let input = "Here is code:\n\n```rust\nfn main() {}\n```\n\nDone.";
    let cleaned = clean_for_tts(input);
    assert!(cleaned.contains("fn main()"));
    assert!(cleaned.contains("Done."));
    assert!(!cleaned.contains("```"));
}

#[test]
fn clean_for_tts_collapses_whitespace() {
    let input = "Hello    world   how   are  you";
    let cleaned = clean_for_tts(input);
    assert_eq!(cleaned, "Hello world how are you");
}

#[test]
fn clean_for_tts_collapses_punctuation() {
    let input = "Wow!!! Really??? Yes...";
    let cleaned = clean_for_tts(input);
    assert_eq!(cleaned, "Wow! Really? Yes.");
}

#[test]
fn clean_for_tts_strips_headers() {
    let input = "## My Header\nSome text";
    let cleaned = clean_for_tts(input);
    assert_eq!(cleaned, "My Header. Some text");
}

#[test]
fn clean_for_tts_strips_bullets() {
    let input = "- First item\n- Second item";
    let cleaned = clean_for_tts(input);
    assert_eq!(cleaned, "First item. Second item");
}

/// #3343: a transcript marker names a file, and a speaker reading `<<IMG:...>>`
/// aloud is the bug this pins. An unclosed block is the other shape: the
/// fallback text is exactly where a block that never got its `>>` lands.
#[test]
fn clean_for_tts_drops_transcript_markers() {
    let input = "Here is the shot <<IMG:/tmp/shot.png>> and the clip <<AUD:/tmp/a.ogg>>, done.";
    let cleaned = clean_for_tts(input);
    assert!(!cleaned.contains("<<"), "a marker survived: {cleaned}");
    assert!(!cleaned.contains(">>"), "a marker tail survived: {cleaned}");
    assert!(
        !cleaned.contains("shot.png") && !cleaned.contains("a.ogg"),
        "a marker payload leaked into the speech: {cleaned}"
    );
    assert!(cleaned.contains("Here is the shot"));
    assert!(cleaned.contains("done."));
}

#[test]
fn clean_for_tts_drops_an_unterminated_spoken_block() {
    let input = "Report is up. <<SPOKEN:the report is up and you";
    let cleaned = clean_for_tts(input);
    assert_eq!(cleaned, "Report is up.");
}

/// #3343: paths are the loudest thing in a report and the least useful spoken.
#[test]
fn clean_for_tts_replaces_paths_with_a_noun() {
    let input = "Fixed src/channels/voice/spoken.rs and /Users/me/.opencrabs/config.toml today.";
    let cleaned = clean_for_tts(input);
    assert!(!cleaned.contains("spoken.rs"), "a path survived: {cleaned}");
    assert!(!cleaned.contains("/Users"), "a path survived: {cleaned}");
    assert!(cleaned.contains("an artifact file"));
}

/// #3343: forty letters of hex is noise in a voice note.
#[test]
fn clean_for_tts_replaces_commit_ids() {
    let cleaned = clean_for_tts("Landed as 3ff45b3ba on main.");
    assert!(!cleaned.contains("3ff45b3ba"), "a sha survived: {cleaned}");
    assert!(cleaned.contains("a commit"));
}

/// A dropped comma is a dropped pause, and the two clauses come out of the
/// speaker as one run-on sentence.
#[test]
fn clean_for_tts_keeps_the_punctuation_around_a_replacement() {
    let cleaned = clean_for_tts("Landed as 3ff45b3ba, then tagged it.");
    assert_eq!(cleaned, "Landed as a commit, then tagged it.");
}

/// The placeholder must not eat ordinary speech: a date and a bare count both
/// look like a hex run or a path to a careless matcher.
#[test]
fn clean_for_tts_keeps_dates_and_counts() {
    let cleaned = clean_for_tts("Shipped on 12/25/2026 and 20261208 items.");
    assert!(
        cleaned.contains("12/25/2026"),
        "a date was eaten: {cleaned}"
    );
    assert!(cleaned.contains("20261208"), "a count was eaten: {cleaned}");
}

/// A slash is not a path. `and/or` is a conjunction and `TypeScript/JavaScript`
/// is a pair of proper nouns, and both are worse spoken as a file.
#[test]
fn clean_for_tts_keeps_ordinary_slash_pairs() {
    let cleaned = clean_for_tts("Either/or: TypeScript/JavaScript work both ship.");
    assert!(
        cleaned.contains("Either/or"),
        "a conjunction was eaten: {cleaned}"
    );
    assert!(
        cleaned.contains("TypeScript/JavaScript"),
        "a pair of names was eaten: {cleaned}"
    );
}

/// `docs/book` carries neither a leading slash nor an extension, and it is the
/// shape a report leads with (#3343).
#[test]
fn clean_for_tts_replaces_an_extensionless_directory() {
    let cleaned = clean_for_tts("Rebuilt docs/book and shipped it.");
    assert!(
        !cleaned.contains("docs/book"),
        "a directory path survived: {cleaned}"
    );
    assert!(cleaned.contains("an artifact file"));
}

#[test]
fn clean_for_tts_replaces_urls() {
    let cleaned = clean_for_tts("See https://example.com/docs for more.");
    assert!(
        !cleaned.contains("example.com"),
        "a url survived: {cleaned}"
    );
    assert!(cleaned.contains("a web page"));
}

/// #3343: the fallback voices a report paragraph, so it gets a sentence ceiling
/// on top of the character one. The block itself is the model's summary and is
/// never cut this way.
#[test]
fn first_paragraph_stops_at_the_sentence_cap() {
    use crate::channels::voice::spoken::first_paragraph;
    let spoken = first_paragraph("One. Two. Three. Four. Five. Six.");
    assert_eq!(spoken, "One. Two. Three. Four.");
}
