//! Heredoc body scanning (#2157, #3350). The marker vocabulary that used to
//! live beside these helpers is gone: detachment is decided by a runtime
//! probe now, so what remains is exactly what the sudo rewrite needs.

use crate::utils::long_command::heredoc_body_ranges;

#[test]
fn a_heredoc_body_is_one_range_through_the_delimiter_line() {
    let cmd = "cat > /tmp/note.md <<'EOF'\nfirst line\nsecond line\nEOF\necho done";
    let ranges = heredoc_body_ranges(cmd);
    assert_eq!(ranges.len(), 1, "one heredoc, one range: {ranges:?}");
    let body = &cmd[ranges[0].clone()];
    assert!(
        body.starts_with("first line"),
        "the range opens at the first body line, not at the opener: {body:?}"
    );
    assert!(
        body.ends_with("EOF\n"),
        "the delimiter line that closes it belongs to the range: {body:?}"
    );
    assert!(!body.contains("cat >"), "the opener is not in the range");
}

#[test]
fn a_quoted_opener_still_opens_and_a_quoted_lookalike_does_not() {
    // `<<` inside a quoted string is not shell syntax: no body opens there,
    // so a later real heredoc is still found from its own line on.
    let cmd = "echo \"see <<EOF\" for docs\ncat > x <<EOF\nbody\nEOF";
    let ranges = heredoc_body_ranges(cmd);
    assert_eq!(ranges.len(), 1, "the lookalike opens nothing: {ranges:?}");
    let body = &cmd[ranges[0].clone()];
    assert!(
        body.starts_with("body"),
        "the body starts at body: {body:?}"
    );
}

#[test]
fn a_here_string_is_not_a_heredoc() {
    // `<<<` feeds a word to stdin; nothing after it opens a body, so the
    // lines that follow are ordinary shell code, not a range.
    let cmd = "cat <<< hello\necho next";
    assert!(
        heredoc_body_ranges(cmd).is_empty(),
        "a here-string opens no body"
    );
}

#[test]
fn an_unterminated_heredoc_runs_to_the_end() {
    // The shell reads it that way too; a range that stops early would let a
    // rewrite touch bytes that are actually data.
    let cmd = "cat > x <<EOF\nnever closed\necho not a command";
    let ranges = heredoc_body_ranges(cmd);
    assert_eq!(ranges.len(), 1);
    assert_eq!(ranges[0].end, cmd.len(), "it runs to the end of the input");
}

#[test]
fn two_heredocs_are_two_ranges() {
    let cmd = "cat > a <<A\nbody a\nA\ncat > b <<B\nbody b\nB\necho done";
    let ranges = heredoc_body_ranges(cmd);
    assert_eq!(ranges.len(), 2, "each heredoc is its own range: {ranges:?}");
    assert!(cmd[ranges[0].clone()].contains("body a"));
    assert!(cmd[ranges[1].clone()].contains("body b"));
}
