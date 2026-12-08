//! Text sanitization shared by every TTS provider.
//!
//! Markdown markers must be stripped before synthesis regardless of which
//! engine speaks the text, so this lives outside the `local-tts` gate: a
//! build without Piper still sends cleaned text to the API providers.

/// Clean text for TTS synthesis: strip markdown formatting markers only,
/// keeping all actual content so the engine reads the full response
/// naturally instead of pronouncing backticks, asterisks and link targets.
pub(crate) fn clean_for_tts(text: &str) -> String {
    let mut s = text.to_string();

    // Transcript markers are never speech (#3343): `<<IMG:path>>`,
    // `<<AUD:path>>` and the rest name a file, and an unterminated
    // `<<SPOKEN:` means the block never closed, so everything from it on is
    // marker text rather than a sentence.
    s = strip_markers(&s);

    // Strip code fence markers (```lang and ```) but keep the code content
    s = s
        .lines()
        .filter(|line| {
            let trimmed = line.trim();
            !trimmed.starts_with("```")
        })
        .collect::<Vec<_>>()
        .join("\n");

    // Remove inline backticks but keep content inside
    s = s.replace('`', "");

    // Remove markdown bold/italic markers (**, *, __)
    s = s.replace("**", "");
    s = s.replace("__", "");
    s = s.replace('*', "");

    // Remove markdown headers (# ## ### etc.) but keep text
    s = s
        .lines()
        .map(|line| line.trim_start_matches('#').trim_start())
        .collect::<Vec<_>>()
        .join("\n");

    // Remove markdown links [text](url) → keep text only
    let mut result = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '[' {
            let mut link_text = String::new();
            let mut found_close = false;
            for c in chars.by_ref() {
                if c == ']' {
                    found_close = true;
                    break;
                }
                link_text.push(c);
            }
            if found_close && chars.peek() == Some(&'(') {
                chars.next(); // skip '('
                for c in chars.by_ref() {
                    if c == ')' {
                        break;
                    }
                }
                result.push_str(&link_text);
            } else {
                result.push_str(&link_text);
            }
        } else {
            result.push(ch);
        }
    }
    s = result;

    // Remove bullet markers (- or •) at start of lines
    s = s
        .lines()
        .map(|line| {
            let trimmed = line.trim_start();
            if let Some(rest) = trimmed.strip_prefix("- ") {
                rest.trim()
            } else if let Some(rest) = trimmed.strip_prefix("• ") {
                rest.trim()
            } else {
                trimmed
            }
        })
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join(". ");

    // A path or a commit id read aloud is a run of letters nobody can use
    // (#3343). The speaker gets a short noun instead.
    s = neutralise_tokens(&s);

    // Collapse repeated punctuation (!!! → !, ??? → ?)
    let mut prev_punct = false;
    let mut cleaned = String::with_capacity(s.len());
    for ch in s.chars() {
        if ch == '!' || ch == '?' {
            if !prev_punct {
                cleaned.push(ch);
            }
            prev_punct = true;
        } else {
            prev_punct = false;
            cleaned.push(ch);
        }
    }
    s = cleaned;

    // Collapse ellipsis (... → .)
    while s.contains("...") {
        s = s.replace("...", ".");
    }
    while s.contains("..") {
        s = s.replace("..", ".");
    }

    // Collapse multiple whitespace/newlines into single space
    s.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .trim()
        .to_string()
}

/// Marker opener for every `<<KIND:payload>>` shape the transcript knows.
const MARKER_OPEN: &str = "<<";

/// Separates a marker's kind from its payload.
const MARKER_SEP: char = ':';

/// Closes a marker.
const MARKER_CLOSE: &str = ">>";

/// Drop every transcript marker from a line of speech.
///
/// A marker is `<<`, a word, `:`, a payload, `>>`, with no `>` or newline in
/// the payload. Anything that does not fit that shape is kept, so a shift
/// operator or an arrow survives. A marker that never closes swallows the rest
/// of the text: that is exactly the shape an unclosed spoken block leaves
/// behind, and the words inside it were never meant for the ear.
fn strip_markers(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find(MARKER_OPEN) {
        let (before, opened) = rest.split_at(start);
        out.push_str(before);
        let after = opened.get(MARKER_OPEN.len()..).unwrap_or_default();
        let kind_len = after
            .char_indices()
            .take_while(|(_, ch)| ch.is_ascii_alphanumeric() || *ch == '_')
            .map(|(index, ch)| index + ch.len_utf8())
            .last();
        let Some(kind_len) = kind_len else {
            out.push_str(MARKER_OPEN);
            rest = after;
            continue;
        };
        let tail = after.get(kind_len..).unwrap_or_default();
        if !tail.starts_with(MARKER_SEP) {
            out.push_str(MARKER_OPEN);
            rest = after;
            continue;
        }
        match tail.find(MARKER_CLOSE) {
            Some(end) => {
                // The offsets are relative to `opened`, the text from the
                // marker's `<<` on: `rest` still holds everything before it.
                rest = opened
                    .get(MARKER_OPEN.len() + kind_len + end + MARKER_CLOSE.len()..)
                    .unwrap_or_default();
            }
            None => rest = "",
        }
    }
    out.push_str(rest);
    out
}

/// Replace the tokens a speaker should never pronounce.
fn neutralise_tokens(text: &str) -> String {
    text.split_whitespace()
        .map(|token| spoken_replacement(token).unwrap_or_else(|| token.to_string()))
        .collect::<Vec<_>>()
        .join(" ")
}

/// What one token becomes before it reaches the speaker, if anything.
///
/// Trailing punctuation is preserved so the sentence keeps its shape, and it
/// is removed before the test so `docs/x.md,` and `docs/x.md.` are both seen
/// as the same path.
fn spoken_replacement(token: &str) -> Option<String> {
    let core = token.trim_end_matches(|c: char| {
        matches!(
            c,
            ',' | ';' | ':' | ')' | '(' | '"' | '\'' | '!' | '?' | ']' | '['
        )
    });
    // The marks taken off the end go back after the noun, so a clause that had
    // a comma still pauses for one.
    let held: String = token.chars().skip(core.chars().count()).collect();
    let (word, tail) = match core.strip_suffix('.') {
        Some(bare) => (bare, format!(".{held}")),
        None => (core, held),
    };
    // A URL is a path with punctuation, and it is never useful spoken.
    if word.contains("://") {
        return Some(format!("a web page{tail}"));
    }
    if looks_like_commit(word) {
        return Some(format!("a commit{tail}"));
    }
    if looks_like_path(word) {
        return Some(format!("an artifact file{tail}"));
    }
    None
}

/// A bare commit id: all hex, long enough to be one, and mixed enough that a
/// word like `facade` or a count like `20261208` cannot be mistaken for it.
fn looks_like_commit(word: &str) -> bool {
    (7..=40).contains(&word.len())
        && word.chars().all(|c| c.is_ascii_hexdigit())
        && word.chars().any(|c| c.is_ascii_digit())
        && word.chars().any(|c| c.is_ascii_alphabetic())
}

/// Absolute paths, and relative ones that read as a chain of names.
///
/// Bare slashes stay: a date like `12/25/2026`, a pair like `and/or` and a
/// language pair like `TypeScript/JavaScript` are speech, `docs/book` and
/// `/Users/me/report.md` are not.
fn looks_like_path(word: &str) -> bool {
    if word.len() < 3 || word.contains("://") {
        return false;
    }
    if word.starts_with("~/") || word.starts_with('/') {
        return true;
    }
    let Some((dir, name)) = word.rsplit_once('/') else {
        return false;
    };
    if dir.is_empty() || name.is_empty() {
        return false;
    }
    if name.rsplit_once('.').is_some_and(|(stem, ext)| {
        let ext_word: String = ext
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric())
            .collect();
        !stem.is_empty() && (1..=8).contains(&ext_word.len())
    }) {
        return true;
    }
    // A chain of names with no extension is still a path, and `docs/book` says
    // nothing to a listener. Three letters is the floor that keeps `and/or` out,
    // a capital at the head of a segment marks a proper noun rather than a
    // directory, and an all-digit chain is a date.
    let segments = word.split('/').collect::<Vec<_>>();
    segments.len() >= 2
        && !segments
            .iter()
            .all(|segment| segment.chars().all(|c| c.is_ascii_digit()))
        && segments.iter().all(|segment| {
            segment.len() >= 3
                && !segment.starts_with(char::is_uppercase)
                && segment
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
        })
}
