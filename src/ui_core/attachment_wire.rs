//! What a turn carries to a paired crab when it has files (#3319).
//!
//! The window's composer appends `<<IMG:…>>` / `<<VID:…>>` / `<<AUD:…>>`
//! markers, and those markers name files on the machine that typed them. Sent
//! to a paired crab unchanged they name paths that do not exist there: the
//! agent finds nothing, or worse, something else that happens to live at the
//! same path on the host.
//!
//! So a file is uploaded first and the marker is rewritten to the copy the
//! host wrote. When an upload is refused (too large, unreadable, the host said
//! no), its marker is **removed**, never left as a local path: a turn that
//! silently points at this disk is worse than a turn that says the file did
//! not go.
//!
//! The rewrite is pure string surgery on purpose. The parser that finds the
//! markers stays where it is (the editor's, which knows that only a trailing
//! run of markers is an attachment), and this module only has to be right
//! about what is done once a path is already known to be one.

use std::path::{Path, PathBuf};

/// The marker kinds an attachment travels as.
pub const MARKER_KINDS: &[&str] = &["IMG", "VID", "AUD"];

/// What happened to one attached file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Upload {
    /// The host took the bytes and wrote them here.
    Done { local: PathBuf, host: String },
    /// The host (or this side's ceiling) refused it.
    Refused { local: PathBuf },
}

/// The payload to send, plus which files made it and which did not.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Prepared {
    pub payload: String,
    /// Files whose markers now name the host's copy.
    pub sent: Vec<PathBuf>,
    /// Files whose markers were stripped because no copy exists there.
    pub refused: Vec<PathBuf>,
}

/// Rewrite every attachment marker in `text` to the host's copy, and strip the
/// marker of every refused file.
///
/// A marker is matched exactly (`<<IMG:<path as the editor wrote it>>`), so a
/// path that is a prefix of another cannot be half-replaced. The marker's kind
/// is kept: an audio clip stays `<<AUD:…>>` on the host, which is what decides
/// how the agent reads it.
pub fn prepare_payload(text: &str, uploads: &[Upload]) -> Prepared {
    let mut payload = text.to_string();
    let mut sent = Vec::new();
    let mut refused = Vec::new();

    for upload in uploads {
        let (local, replacement) = match upload {
            Upload::Done { local, host } => (local, Some(host.as_str())),
            Upload::Refused { local } => (local, None),
        };
        for kind in MARKER_KINDS {
            let marker = format!("<<{kind}:{}>>", local.display());
            if !payload.contains(&marker) {
                continue;
            }
            match replacement {
                Some(host) => {
                    payload = payload.replace(&marker, &format!("<<{kind}:{host}>>"));
                }
                None => {
                    // Take the separating space with it: the editor appends
                    // ` <marker>`, and leaving a double space where a file
                    // used to be reads like a typo in the human's own words.
                    let with_space = format!(" {marker}");
                    payload = if payload.contains(&with_space) {
                        payload.replace(&with_space, "")
                    } else {
                        payload.replace(&marker, "")
                    };
                }
            }
        }
        match replacement {
            Some(_) => sent.push(local.clone()),
            None => refused.push(local.clone()),
        }
    }

    Prepared {
        payload: payload.trim_end().to_string(),
        sent,
        refused,
    }
}

/// Whether a path still appears as one of its markers anywhere in `payload`.
///
/// The one check worth repeating after the rewrite: the whole point of this
/// module is that a local path never crosses the wire, and a caller can assert
/// it on the payload it is about to send instead of trusting the loop above.
pub fn still_names(payload: &str, local: &Path) -> bool {
    MARKER_KINDS
        .iter()
        .any(|kind| payload.contains(&format!("<<{kind}:{}>>", local.display())))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn done(local: &str, host: &str) -> Upload {
        Upload::Done {
            local: PathBuf::from(local),
            host: host.to_string(),
        }
    }

    #[test]
    fn a_marker_names_the_hosts_copy_in_the_same_kind() {
        let prepared = prepare_payload(
            "olha isto <<IMG:/home/me/praia.png>>",
            &[done("/home/me/praia.png", "/host/a2a-inbox/1-praia.png")],
        );
        assert_eq!(
            prepared.payload,
            "olha isto <<IMG:/host/a2a-inbox/1-praia.png>>"
        );
        assert_eq!(prepared.refused, Vec::<PathBuf>::new());
        assert!(!still_names(
            &prepared.payload,
            Path::new("/home/me/praia.png")
        ));
    }

    #[test]
    fn a_clip_keeps_its_own_kind() {
        let prepared = prepare_payload(
            "<<AUD:/tmp/voice.ogg>>",
            &[done("/tmp/voice.ogg", "/host/a2a-inbox/2-voice.ogg")],
        );
        assert_eq!(prepared.payload, "<<AUD:/host/a2a-inbox/2-voice.ogg>>");
    }

    #[test]
    fn a_refused_file_leaves_no_local_path_behind() {
        let prepared = prepare_payload(
            "vê o vídeo <<VID:/tmp/filme.mp4>>",
            &[Upload::Refused {
                local: PathBuf::from("/tmp/filme.mp4"),
            }],
        );
        assert_eq!(prepared.payload, "vê o vídeo");
        assert_eq!(prepared.refused, vec![PathBuf::from("/tmp/filme.mp4")]);
        assert!(!prepared.payload.contains("/tmp/filme.mp4"));
    }

    #[test]
    fn a_turn_of_only_refused_files_ends_empty() {
        // The caller refuses the send on this: nothing words-wise is left, and
        // sending an empty turn would open a session on the host for a file
        // that never went.
        let prepared = prepare_payload(
            "<<IMG:/tmp/a.png>>",
            &[Upload::Refused {
                local: PathBuf::from("/tmp/a.png"),
            }],
        );
        assert!(prepared.payload.is_empty());
    }

    #[test]
    fn two_files_are_both_rewired_and_a_refused_one_is_dropped() {
        let prepared = prepare_payload(
            "duas <<IMG:/tmp/a.png>> <<VID:/tmp/b.mov>>",
            &[
                done("/tmp/a.png", "/host/a2a-inbox/3-a.png"),
                Upload::Refused {
                    local: PathBuf::from("/tmp/b.mov"),
                },
            ],
        );
        assert_eq!(prepared.payload, "duas <<IMG:/host/a2a-inbox/3-a.png>>");
        assert_eq!(prepared.sent, vec![PathBuf::from("/tmp/a.png")]);
        assert_eq!(prepared.refused, vec![PathBuf::from("/tmp/b.mov")]);
    }

    #[test]
    fn a_prefix_path_is_not_half_replaced() {
        let prepared = prepare_payload(
            "<<IMG:/tmp/a.png>> and <<IMG:/tmp/a.png.bak>>",
            &[done("/tmp/a.png", "/host/a.png")],
        );
        assert_eq!(
            prepared.payload,
            "<<IMG:/host/a.png>> and <<IMG:/tmp/a.png.bak>>"
        );
    }

    #[test]
    fn words_without_attachments_are_untouched() {
        let prepared = prepare_payload("só palavras", &[]);
        assert_eq!(prepared.payload, "só palavras");
        assert!(prepared.sent.is_empty() && prepared.refused.is_empty());
    }
}
