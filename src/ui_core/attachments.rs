//! Attachment markers: the `<<IMG:..>>` / `<<VID:..>>` / `<<AUD:..>>` tail a
//! send appends, and the transfer of those files to a paired crab (#3319).
//!
//! The reading half moved here out of the window's editor so the sender, the
//! transcript and any surface that rewrites a body share one definition of what
//! a marker is. The transfer half lives here because both ends of the wire need
//! the same ceiling: a send to another box used to carry
//! `<<IMG:/Users/someone/Pictures/x.png>>`, a path that only exists on the
//! machine that typed it, so the host's agent opened nothing.

use std::ops::Range;
use std::path::PathBuf;

/// The largest file a paired crab is offered, in bytes, before base64.
///
/// 20 MiB: a screenshot, a document or a voice note travels; a video library
/// does not. The window refuses at this ceiling before it reads the file, and
/// the host refuses the same number before it writes anything, so neither side
/// can be talked into holding the other's oversized payload.
pub const MAX_UPLOAD_BYTES: usize = 20 * 1024 * 1024;

/// The JSON body one upload can occupy: base64's four thirds plus room for the
/// envelope. The gateway raises axum's 2 MB default to this for the JSON-RPC
/// route only, and the window refuses before encoding anything near it.
pub const MAX_UPLOAD_BODY_BYTES: usize = MAX_UPLOAD_BYTES / 3 * 4 + 1024 * 1024;

/// The marker kinds, the three the send path writes.
pub const KINDS: &[&str] = &["IMG", "VID", "AUD"];

/// Where the attachment markers at the end of one line begin, if it has any
/// (#3092).
///
/// A marker is an attachment only where the send path put it: appended after
/// the words. `words <<IMG:..>> <<IMG:..>>` is two files and
/// `I quoted <<AUD:/x.ogg>> in this sentence` is none. Reading every marker
/// anywhere in the body made a reply that quoted one draw a player for a clip
/// it never sent, and a quote shortened with an ellipsis then opened nothing
/// when pressed. The tail is read from the end, so a run of markers is found
/// without knowing how many there are.
fn trailing_markers(text: &str) -> Option<usize> {
    let trimmed = text.trim_end();
    let mut start = trimmed.len();
    while let Some(head) = trimmed.get(..start) {
        let head = head.trim_end();
        if !head.ends_with(">>") {
            break;
        }
        let Some(open) = head.rfind("<<") else {
            break;
        };
        let Some(close) = head.len().checked_sub(2) else {
            break;
        };
        let Some(marker) = head.get(open + 2..close) else {
            break;
        };
        let Some((kind, path)) = marker.split_once(':') else {
            break;
        };
        if !KINDS.contains(&kind) || path.is_empty() {
            break;
        }
        start = open;
    }
    (start < trimmed.len()).then_some(start)
}

/// Where each line's own attachment markers begin, as byte offsets into `text`.
///
/// A body is not always one authored line. A message typed while a turn is
/// running is spliced onto the one before it with a newline
/// (`QueuedUserMessage::join`), and a background task's notice is appended the
/// same way, so a stored body reads `words <<AUD:..>>\n🔧 notice`. Every one of
/// those entries still ends with its own markers, but only the last entry is the
/// end of the BODY, and reading the body's tail left every earlier marker in
/// place: the bubble printed a raw `<<AUD:...>>` for a clip whose player was
/// drawn beside it, once per joined message (#3099).
///
/// Reading line by line keeps #3092 whole: a marker quoted inside a sentence has
/// words after it on its own line, so it is still not an attachment.
pub fn attachment_spans(text: &str) -> Vec<Range<usize>> {
    let mut spans = Vec::new();
    let mut offset = 0usize;
    for line in text.split_inclusive('\n') {
        if let Some(start) = trailing_markers(line) {
            // `trim_end` drops the line's newline (and a `\r` before it), which
            // is exactly where the run stops counting as the line's tail.
            spans.push(offset + start..offset + line.trim_end().len());
        }
        offset += line.len();
    }
    spans
}

/// The paths carried by `<<IMG:...>>` / `<<VID:...>>` / `<<AUD:...>>` markers in
/// a message.
///
/// Pure string work, so it is testable without a window, and shared by the
/// transcript that draws the tiles and the send path that tracks each
/// attachment against the session.
pub fn marker_paths(text: &str) -> Vec<PathBuf> {
    markers(text).into_iter().map(|found| found.path).collect()
}

/// One attachment marker and the bytes it occupies in the body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MarkerRef {
    /// `IMG`, `VID` or `AUD`.
    pub kind: &'static str,
    /// The path the marker names, as written.
    pub path: PathBuf,
    /// Byte range of the whole `<<KIND:path>>`, so a caller can rewrite it
    /// without re-parsing the body.
    pub span: Range<usize>,
}

/// Every attachment marker in a body, with the span each one occupies.
///
/// The same line tails [`attachment_spans`] finds, split into one entry per
/// marker. Spans are what makes a rewrite safe: a marker is replaced where it
/// sits, never rebuilt from a second reading of the text.
pub fn markers(text: &str) -> Vec<MarkerRef> {
    let mut found = Vec::new();
    for span in attachment_spans(text) {
        let Some(run) = text.get(span.clone()) else {
            continue;
        };
        let mut base = span.start;
        let mut rest = run;
        while let Some(start) = rest.find("<<") {
            let Some(after) = rest.get(start + 2..) else {
                break;
            };
            let Some(end) = after.find(">>") else {
                break;
            };
            let Some(marker) = after.get(..end) else {
                break;
            };
            if let Some((kind, path)) = marker.split_once(':')
                && let Some(kind) = KINDS.iter().copied().find(|known| *known == kind)
                && !path.is_empty()
            {
                let at = base + start;
                found.push(MarkerRef {
                    kind,
                    path: PathBuf::from(path),
                    span: at..at + 2 + end + 2,
                });
            }
            let advance = start + 2 + end + 2;
            rest = rest.get(advance..).unwrap_or_default();
            base += advance;
        }
    }
    found
}

/// Rewrite a body's markers through `swaps`, in place, back to front so an
/// earlier marker's span stays valid while a later one is replaced.
///
/// `Some(path)` becomes `<<KIND:path>>`; `None` drops the marker. A path that
/// could not travel is dropped rather than left naming this machine's disk: the
/// marker is what the agent over there reads, and a path that does not exist on
/// that box burns its turn (#3319).
pub fn rewrite_markers(text: &str, swaps: &[(MarkerRef, Option<String>)]) -> String {
    let mut out = text.to_string();
    let mut ordered: Vec<&(MarkerRef, Option<String>)> = swaps.iter().collect();
    ordered.sort_by_key(|(found, _)| std::cmp::Reverse(found.span.start));
    for (found, replacement) in ordered {
        // A span from another body cannot be trusted: replacing it would cut
        // the text at an offset that no longer means anything.
        if out
            .get(found.span.clone())
            .is_none_or(|at| !at.starts_with("<<"))
        {
            continue;
        }
        let written = match replacement {
            Some(path) => format!("<<{}:{}>>", found.kind, path),
            None => String::new(),
        };
        out.replace_range(found.span.clone(), &written);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_quoted_marker_mid_sentence_is_not_an_attachment() {
        assert!(markers("I quoted <<AUD:/tmp/x.ogg>> in this sentence").is_empty());
        assert!(markers("just words, <<FILE:/tmp/x>> and <<IMG:>>").is_empty());
    }

    #[test]
    fn a_tail_run_is_one_marker_each_with_its_own_span() {
        let text = "two of them <<IMG:/a.png>> <<VID:/b.mov>>";
        let found = markers(text);
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].kind, "IMG");
        assert_eq!(found[0].path, PathBuf::from("/a.png"));
        assert_eq!(&text[found[0].span.clone()], "<<IMG:/a.png>>");
        assert_eq!(&text[found[1].span.clone()], "<<VID:/b.mov>>");
    }

    #[test]
    fn every_joined_line_keeps_its_own_tail() {
        let text = "words <<AUD:/a.ogg>>\nnotice <<IMG:/b.png>>";
        let found = markers(text);
        assert_eq!(found.len(), 2);
        assert_eq!(found[1].path, PathBuf::from("/b.png"));
    }

    #[test]
    fn a_rewrite_swaps_the_path_and_keeps_the_kind() {
        let text = "look <<IMG:/here/a.png>>";
        let found = markers(text);
        let swapped = rewrite_markers(
            text,
            &[(found[0].clone(), Some("/there/b.png".to_string()))],
        );
        assert_eq!(swapped, "look <<IMG:/there/b.png>>");
    }

    #[test]
    fn a_dropped_marker_leaves_the_words_and_no_path() {
        let text = "look <<IMG:/here/a.png>>";
        let found = markers(text);
        let swapped = rewrite_markers(text, &[(found[0].clone(), None)]);
        assert_eq!(swapped.trim_end(), "look");
        assert!(!swapped.contains("/here/"));
    }

    #[test]
    fn a_span_from_another_body_is_refused_not_cut() {
        let found = markers("<<IMG:/a.png>>");
        // A different body: the offsets no longer name a marker.
        let swapped = rewrite_markers("nothing here", &[(found[0].clone(), Some("/b".into()))]);
        assert_eq!(swapped, "nothing here");
    }

    #[test]
    fn the_ceiling_leaves_room_for_the_envelope() {
        let encoded = MAX_UPLOAD_BYTES.div_ceil(3) * 4;
        assert!(MAX_UPLOAD_BODY_BYTES > encoded);
        assert_eq!(MAX_UPLOAD_BYTES, 20 * 1024 * 1024);
    }
}
