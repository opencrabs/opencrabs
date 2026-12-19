//! Bounded loading for documents shown inside a UI preview.
//!
//! This module only reads and validates text. Markdown parsing and painting
//! belong to the frontend, so a slow or oversized file never does work on the
//! render thread.

use std::fmt;
use std::fs::File;
use std::io::Read;
use std::path::Path;

pub const MAX_DOCUMENT_BYTES: usize = 2 * 1024 * 1024;
pub const MAX_DOCUMENT_CHARS: usize = 200_000;

/// Text file extensions, each written with its dot (#3462).
///
/// One list answers "is this file text" on every surface. The terminal reads
/// it to inline a pasted path, and the document preview maps every entry to
/// plain text. It lived in the terminal alone, so a `.json` report inlined
/// into a prompt there and drew an empty card in the window.
pub const TEXT_EXTENSIONS: &[&str] = &[
    ".txt",
    ".md",
    ".rst",
    ".log",
    ".json",
    ".yaml",
    ".yml",
    ".toml",
    ".xml",
    ".csv",
    ".tsv",
    ".js",
    ".mjs",
    ".ts",
    ".py",
    ".rb",
    ".sh",
    ".rs",
    ".go",
    ".java",
    ".c",
    ".cpp",
    ".h",
    ".html",
    ".htm",
    ".css",
    ".sql",
    // #1743: the most common languages and configs missing from the table.
    ".swift",
    ".dart",
    ".zig",
    ".tsx",
    ".jsx",
    ".kt",
    ".kts",
    ".scala",
    ".lua",
    ".php",
    ".pl",
    ".ex",
    ".exs",
    ".elm",
    ".clj",
    ".erl",
    ".nim",
    ".vue",
    ".svelte",
    ".astro",
    ".graphql",
    ".proto",
    ".ini",
    ".cfg",
    ".conf",
    ".env",
    ".properties",
    ".bat",
    ".ps1",
    ".zsh",
    ".diff",
    ".patch",
    ".ipynb",
    ".lock",
    ".gitignore",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DocumentKind {
    Markdown,
    PlainText,
    /// A binary Office archive (docx/pptx/xlsx/...) whose text the reader
    /// extracts through the shared brain core instead of reading as UTF-8
    /// (#3487).
    Office,
}

impl DocumentKind {
    pub fn of_path(path: &Path) -> Option<Self> {
        // A dotfile such as `.env` has no extension, so its whole name is one (#3462).
        let raw = path.extension().or_else(|| path.file_name())?;
        let extension = raw.to_str()?;
        if extension.eq_ignore_ascii_case("md") || extension.eq_ignore_ascii_case("markdown") {
            Some(Self::Markdown)
        } else if is_office_extension(extension) {
            Some(Self::Office)
        } else if is_text_extension(extension) {
            Some(Self::PlainText)
        } else {
            None
        }
    }
}

/// Office archive extensions the document reader extracts (#3487). The list
/// lives here so of_path is the one answer for "does this open in the reader";
/// the extraction itself stays in brain::tools::doc_parser, so ui_core gains
/// no byte-slice site.
fn is_office_extension(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        "docx" | "doc" | "pptx" | "xlsx" | "xlsm" | "xlsb" | "xls" | "ods"
    )
}

/// The list writes each extension with its dot, because the terminal matches a
/// pasted name with `ends_with`. `Path::extension` hands over the name alone,
/// so the dot is put back (#3462).
fn is_text_extension(name: &str) -> bool {
    let dotted = if name.starts_with('.') {
        name.to_ascii_lowercase()
    } else {
        format!(".{name}").to_ascii_lowercase()
    };
    TEXT_EXTENSIONS.contains(&dotted.as_str())
}

#[derive(Debug, PartialEq, Eq)]
pub struct LoadedDocument {
    pub text: String,
    pub truncated: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub enum DocumentLoadError {
    Io(String),
    NotAFile,
    InvalidUtf8,
    /// An Office archive opened but its text could not be extracted (#3487).
    Extraction(String),
}

impl fmt::Display for DocumentLoadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(message) => write!(f, "{message}"),
            Self::NotAFile => f.write_str("the path is not a regular file"),
            Self::InvalidUtf8 => f.write_str("the file is not valid UTF-8 text"),
            Self::Extraction(message) => write!(f, "{message}"),
        }
    }
}

pub fn load(path: &Path) -> Result<LoadedDocument, DocumentLoadError> {
    load_with_limits(path, MAX_DOCUMENT_BYTES, MAX_DOCUMENT_CHARS)
}

pub fn load_with_limits(
    path: &Path,
    max_bytes: usize,
    max_chars: usize,
) -> Result<LoadedDocument, DocumentLoadError> {
    let metadata = path
        .metadata()
        .map_err(|error| DocumentLoadError::Io(error.to_string()))?;
    if !metadata.is_file() {
        return Err(DocumentLoadError::NotAFile);
    }

    // Office files are binary archives, not UTF-8: extract their text through
    // the shared brain core, then apply the same character cap (#3487). The
    // extraction runs on the caller's background executor, off the UI thread.
    if DocumentKind::of_path(path) == Some(DocumentKind::Office) {
        let mut text = crate::brain::tools::doc_parser::office_text_sync(path)
            .map_err(|error| DocumentLoadError::Extraction(error.to_string()))?;
        let mut truncated = false;
        if let Some((end, _)) = text.char_indices().nth(max_chars) {
            text.truncate(end);
            truncated = true;
        }
        return Ok(LoadedDocument { text, truncated });
    }

    let mut bytes = Vec::new();
    File::open(path)
        .map_err(|error| DocumentLoadError::Io(error.to_string()))?
        .take(max_bytes as u64)
        .read_to_end(&mut bytes)
        .map_err(|error| DocumentLoadError::Io(error.to_string()))?;
    let mut truncated = metadata.len() > max_bytes as u64;

    // A byte limit can end inside a codepoint. Only that final, incomplete
    // sequence is removable; malformed UTF-8 elsewhere is an honest error.
    let mut text = match std::str::from_utf8(&bytes) {
        Ok(text) => text.to_owned(),
        Err(error) if truncated && error.error_len().is_none() => {
            std::str::from_utf8(&bytes[..error.valid_up_to()])
                .expect("the valid prefix of truncated UTF-8 remains valid")
                .to_owned()
        }
        Err(_) => return Err(DocumentLoadError::InvalidUtf8),
    };

    if let Some((end, _)) = text.char_indices().nth(max_chars) {
        text.truncate(end);
        truncated = true;
    }

    Ok(LoadedDocument { text, truncated })
}
