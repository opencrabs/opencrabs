//! Heredoc scanning shared by the bash tool's in-place rewrites (#2157).
//!
//! A heredoc body is data written to a file or fed to an interpreter, never
//! a command this shell runs. Callers that rewrite shell syntax in place
//! (the `sudo` flag injection) need to know where those bodies are, so a
//! `sudo ` that only appears inside one is left alone.
//!
//! This module used to also decide which commands are long enough to run
//! detached, off a list of command names. That decision is no longer made
//! from the text at all: the command runs under a probe and detaches itself
//! the moment it outlives the window (#3350), so there is no vocabulary to
//! maintain and no marker a heredoc body can trip by accident.

use crate::utils::shell_scan;

/// Byte ranges of every heredoc body in `command`, including the delimiter
/// line that closes it.
///
/// A body is data, never a command. The ranges sit over the original string
/// so a caller can keep the byte offsets it already has. `sudo` detection
/// needs exactly that: it has to rewrite the `sudo` word it finds, and must
/// not touch one that only appears inside a body (#2157).
pub(crate) fn heredoc_body_ranges(command: &str) -> Vec<std::ops::Range<usize>> {
    let mut ranges = Vec::new();
    let mut pending: Option<String> = None;
    let mut body_start: Option<usize> = None;
    let mut offset = 0usize;

    for line in command.split_inclusive('\n') {
        let line_start = offset;
        offset += line.len();
        let text = line.trim_end_matches(['\n', '\r']);

        match pending.as_deref() {
            Some(delim) => {
                body_start.get_or_insert(line_start);
                if text.trim() == delim {
                    ranges.push(body_start.take().unwrap_or(line_start)..offset);
                    pending = None;
                }
            }
            None => {
                if let Some(delim) = heredoc_opened_outside_quotes(text) {
                    pending = Some(delim);
                }
            }
        }
    }

    // An unterminated heredoc runs to the end of the input, which is how the
    // shell reads it too.
    if let Some(start) = body_start {
        ranges.push(start..command.len());
    }
    ranges
}

/// The delimiter of a heredoc opened on `line`, but only when the `<<` is shell
/// syntax. `heredoc_delimiter` scans the raw text, so `echo "see <<EOF"` would
/// open a body that does not exist and hide every later line from a caller.
fn heredoc_opened_outside_quotes(line: &str) -> Option<String> {
    let scanned = shell_scan::scan(line);
    let chars: Vec<char> = line.chars().collect();
    let positions: Vec<usize> = line.char_indices().map(|(at, _)| at).collect();

    let mut i = 0;
    while i + 1 < chars.len() {
        if chars[i] != '<' || chars[i + 1] != '<' {
            i += 1;
            continue;
        }
        if scanned[i].literal || scanned[i + 1].literal {
            i += 1;
            continue;
        }
        // `<<<` feeds a word to stdin; nothing after it opens a body. Skip
        // the whole operator: advancing one char would match its tail pair
        // again and read a here-string word as a heredoc delimiter.
        if chars.get(i + 2) == Some(&'<') {
            i += 3;
            continue;
        }
        if let Some(delim) = heredoc_delimiter(&line[positions[i]..]) {
            return Some(delim);
        }
        i += 1;
    }
    None
}

/// The delimiter word of the first heredoc opened on `line`, if any. Handles
/// `<<EOF`, `<<-EOF`, `<<'EOF'` and `<<"EOF"`; `<<<` is a here-string, not one.
fn heredoc_delimiter(line: &str) -> Option<String> {
    let bytes = line.as_bytes();
    let mut i = 0;
    while i + 1 < bytes.len() {
        if bytes[i] != b'<' || bytes[i + 1] != b'<' {
            i += 1;
            continue;
        }
        if bytes.get(i + 2) == Some(&b'<') {
            i += 3;
            continue;
        }
        let mut j = i + 2;
        if bytes.get(j) == Some(&b'-') {
            j += 1;
        }
        while matches!(bytes.get(j), Some(&b' ') | Some(&b'\t')) {
            j += 1;
        }
        let quote = match bytes.get(j) {
            Some(&b'\'') => Some(b'\''),
            Some(&b'"') => Some(b'"'),
            _ => None,
        };
        if quote.is_some() {
            j += 1;
        }
        let start = j;
        while let Some(&c) = bytes.get(j) {
            match quote {
                Some(q) if c == q => break,
                Some(_) => j += 1,
                None if c.is_ascii_alphanumeric() || c == b'_' => j += 1,
                None => break,
            }
        }
        if j > start {
            return Some(line[start..j].to_string());
        }
        i = j.max(i + 2);
    }
    None
}
