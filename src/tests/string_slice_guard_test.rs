//! Guard: a new byte slice on a string the source itself names as one.
//!
//! CI's byte-slice ratchet (`scripts/check-byte-slice-ratchet.py`) is the
//! authority on where a `str` is cut at a byte index. It needs a full clippy
//! run to answer, and nothing local asked the question, so a new site
//! compiled, passed `cargo test`, and put the Lint job red after the push.
//!
//! This guard asks a narrower question, with no types at all: is an identifier
//! sliced by a range (`name[from..to]`, `name[..to]`, `name[from..]`) in the
//! function that declares it a string for certain? Certain is a `&str` or
//! `String` parameter, a `let` with that type, or an initializer that can only
//! make a string (`include_str!`, `format!`, `String::from`, `.to_string()`, a
//! literal). The answer is checked against the same baseline file the ratchet
//! reads: a site the baseline already lists is the ratchet's business, not this
//! one. So the guard never claims anything clippy has not claimed, and a new
//! site fails `cargo test` before it reaches CI.
//!
//! What stays with clippy: a string declared any other way (`let full = match
//! ..`), a name shadowed into a string after its first claim, a single index
//! (`name[i]`, which is `clippy::string_index`), and a slice whose index spans
//! lines. None of those is certain from the text, so none is guessed.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

const BASELINE: &str = include_str!("../../scripts/byte-slice-baseline.txt");

// ── the baseline ────────────────────────────────────────────────────────

/// The sites the ratchet already counts, by path: `<count>\t<path>\t<expr>`.
fn baseline_sites(text: &str) -> HashMap<&str, HashSet<&str>> {
    let mut sites: HashMap<&str, HashSet<&str>> = HashMap::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut parts = line.split('\t');
        let fields = (parts.next(), parts.next(), parts.next(), parts.next());
        if let (Some(_), Some(path), Some(expr), None) = fields {
            sites.entry(path).or_default().insert(expr);
        }
    }
    sites
}

// ── masking ─────────────────────────────────────────────────────────────

#[derive(Default)]
struct Mask {
    /// Inside a `/* .. */` comment.
    block: bool,
    /// Inside a `".."` literal.
    string: bool,
    /// Inside a raw string, by the number of hashes it opened with.
    raw: usize,
}

fn is_ident(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

/// How many hashes a raw string opening at `i` carries: `r"`, `r#"`, `br#"`.
fn raw_opening(bytes: &[u8], i: usize) -> Option<usize> {
    let prev = if i == 0 { b' ' } else { bytes[i - 1] };
    if is_ident(prev) {
        return None;
    }
    let start = if matches!(bytes.get(i), Some(b'r')) {
        i
    } else if matches!(bytes.get(i), Some(b'b' | b'c')) && matches!(bytes.get(i + 1), Some(b'r')) {
        i + 1
    } else {
        return None;
    };
    let mut hashes = 0;
    while matches!(bytes.get(start + 1 + hashes), Some(b'#')) {
        hashes += 1;
    }
    matches!(bytes.get(start + 1 + hashes), Some(b'"')).then_some(hashes)
}

/// The line with its comments and literals blanked, each masked byte a space.
///
/// Brackets and braces inside a literal or a comment are not code: counted as
/// code they end a function early or open one that never closes.
fn code_of(line: &str, mask: &mut Mask) -> String {
    let bytes = line.as_bytes();
    let mut out = vec![b' '; bytes.len()];
    let mut i = 0;
    while i < bytes.len() {
        if mask.block {
            if bytes[i..].starts_with(b"*/") {
                mask.block = false;
                i += 2;
            } else {
                i += 1;
            }
            continue;
        }
        if mask.raw > 0 {
            let close = bytes[i] == b'"'
                && bytes[i + 1..].len() >= mask.raw
                && bytes[i + 1..=i + mask.raw].iter().all(|b| *b == b'#');
            i += if close { mask.raw + 1 } else { 1 };
            if close {
                mask.raw = 0;
            }
            continue;
        }
        if mask.string {
            if bytes[i] == b'\\' {
                i += 2;
                continue;
            }
            if bytes[i] == b'"' {
                mask.string = false;
            }
            i += 1;
            continue;
        }
        if let Some(hashes) = raw_opening(bytes, i) {
            mask.raw = hashes;
            i += hashes + 2 + usize::from(bytes[i] != b'r');
            continue;
        }
        match bytes[i] {
            b'/' if bytes[i..].starts_with(b"//") => break,
            b'/' if bytes[i..].starts_with(b"/*") => {
                mask.block = true;
                i += 2;
            }
            // A byte string (`b"..}"`) closes the way a string does.
            b'"' => {
                mask.string = true;
                i += 1;
            }
            b'\'' if !lifetime(bytes, i) => {
                // A character literal: `'x'`, `'\n'`, `'\u{41}'`, `b'x'`.
                i += 1;
                while i < bytes.len() && bytes[i] != b'\'' {
                    i += if bytes[i] == b'\\' { 2 } else { 1 };
                }
                i += 1;
            }
            _ => {
                out[i] = bytes[i];
                i += 1;
            }
        }
    }
    String::from_utf8(out).expect("masking keeps the line's own bytes")
}

/// Whether the quote at `i` opens a lifetime (`'a`) rather than a character.
fn lifetime(bytes: &[u8], i: usize) -> bool {
    match bytes.get(i + 1) {
        // An escape opens a character: `'\n'`, `'\u{41}'`.
        Some(b'\\') => false,
        // A character closes on the next byte: `'x'`, `'}'`.
        Some(_) => bytes.get(i + 2) != Some(&b'\''),
        // Only the apostrophe is on the line: `'a` is a lifetime.
        None => true,
    }
}

// ── the scan ────────────────────────────────────────────────────────────

/// A function's body, with every name it has declared to be a string.
#[derive(Default)]
struct Scope {
    certain: HashSet<String>,
    /// The brace depth at which the function opened.
    at: i64,
    /// Whether the function's opening brace has been read.
    opened: bool,
}

/// The head of `text`, from byte `n`.
fn skip(text: &str, n: usize) -> &str {
    text.get(n..).unwrap_or("")
}

/// `&str`, `&'a str`, `&String`, `String`, `std::string::String`.
fn is_string_type(ty: &str) -> bool {
    let mut rest = ty.trim_start();
    loop {
        if rest.starts_with('&') {
            rest = skip(rest, 1).trim_start();
        } else if rest.starts_with('\'') {
            // A lifetime: `'a`, `'static`.
            let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
            rest = skip(rest, end).trim_start();
        } else {
            break;
        }
    }
    let head: String = rest
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == ':')
        .collect();
    matches!(
        head.as_str(),
        "str" | "String" | "std::string::String" | "alloc::string::String"
    )
}

/// The parameters a signature types as strings.
fn string_params(signature: &str) -> HashSet<String> {
    let bytes = signature.as_bytes();
    let mut names = HashSet::new();
    for (i, byte) in bytes.iter().enumerate() {
        if *byte != b':' || bytes.get(i + 1) == Some(&b':') || (i > 0 && bytes[i - 1] == b':') {
            continue;
        }
        // The parameter's name ends right before its colon.
        let mut start = i;
        while start > 0 && is_ident(bytes[start - 1]) {
            start -= 1;
        }
        let Some(name) = signature.get(start..i) else {
            continue;
        };
        if is_string_type(skip(signature, i + 1)) {
            names.insert(name.to_string());
        }
    }
    names
}

/// A `fn` header: every word before `fn` is a modifier.
fn is_fn_header(code: &str) -> bool {
    let words: Vec<&str> = code.split_whitespace().collect();
    let Some(at) = words.iter().position(|word| *word == "fn") else {
        return false;
    };
    words[..at].iter().all(|word| {
        matches!(
            *word,
            "pub" | "pub(crate)" | "pub(super)" | "const" | "async" | "unsafe" | "default"
        ) || word.starts_with("extern")
            || word.starts_with('#')
    })
}

/// Whether an initializer can only make a string. `init` is `raw` with its
/// literals blanked, so a literal shows in `raw` and not in `init`.
fn certain_initializer(init: &str, raw: &str) -> bool {
    let init = init.trim();
    let raw = raw.trim();
    let literal = raw.starts_with('"') || raw.starts_with("r\"") || raw.starts_with("r#");
    (literal && (init.is_empty() || init.ends_with(".to_owned()")))
        || [
            "include_str!(",
            "format!(",
            "concat!(",
            "env!(",
            "stringify!(",
            "line!(",
            "String::from(",
            "String::new()",
            "String::with_capacity(",
        ]
        .iter()
        .any(|head| init.starts_with(head))
        || [
            ".to_string()",
            ".to_lowercase()",
            ".to_uppercase()",
            ".to_ascii_lowercase()",
            ".to_ascii_uppercase()",
            ".trim()",
            ".trim_start()",
            ".trim_end()",
        ]
        .iter()
        .any(|tail| init.ends_with(tail))
        || (init.ends_with(')') && (init.contains(".join(") || init.contains(".replace(")))
}

/// The names a line's `let` statements declare to be strings, and the ones
/// they shadow into something else. `code` is `raw` with its literals and
/// comments blanked, so the two share every offset.
fn string_lets(code: &str, raw: &str, into: &mut HashSet<String>) {
    let bytes = code.as_bytes();
    let mut from = 0;
    while let Some(at) = code.get(from..).and_then(|rest| rest.find("let ")) {
        let start = from + at;
        from = start + 4;
        if start > 0 && (is_ident(bytes[start - 1]) || bytes[start - 1] == b'.') {
            continue;
        }
        let mut i = start + 4;
        let spaces = |i: &mut usize| {
            while matches!(bytes.get(*i), Some(b' ' | b'\t')) {
                *i += 1;
            }
        };
        spaces(&mut i);
        if code.get(i..).is_some_and(|rest| rest.starts_with("mut ")) {
            i += 4;
            spaces(&mut i);
        }
        let name_start = i;
        while matches!(bytes.get(i), Some(byte) if is_ident(*byte)) {
            i += 1;
        }
        let Some(name) = code.get(name_start..i) else {
            continue;
        };
        spaces(&mut i);
        let certain = match bytes.get(i) {
            // `let name: String = ..`, `let name: &str = ..`
            Some(b':') => {
                let end = code
                    .get(i + 1..)
                    .and_then(|rest| rest.find('='))
                    .map_or(code.len(), |at| i + 1 + at);
                code.get(i + 1..end).is_some_and(is_string_type)
            }
            // `let name = <initializer>;`
            Some(b'=') => {
                let Some(end) = code
                    .get(i + 1..)
                    .and_then(|rest| rest.find(';'))
                    .map(|at| i + 1 + at)
                else {
                    continue;
                };
                let Some((init, raw)) = code.get(i + 1..end).zip(raw.get(i + 1..end)) else {
                    continue;
                };
                let init = init.trim_end();
                let init = init.strip_suffix('?').unwrap_or(init);
                certain_initializer(init, raw)
            }
            // `if let Some(x) = ..`: no claim either way.
            _ => continue,
        };
        if certain {
            into.insert(name.to_string());
        } else {
            into.remove(name);
        }
    }
}

/// Every `name[index]` on a line, in order, each read from `raw` the way the
/// ratchet reads it: the source's own text, from the name to the bracket that
/// closes the index. An index can hold a slice of its own (`a[b[c..d]]`), so
/// the first `]` is not always the end, and a literal in it is text to the
/// ratchet. `code` is `raw` with its literals and comments blanked: the two
/// share every offset, and a bracket inside a literal is never counted.
fn range_slices(code: &str, raw: &str) -> Vec<(String, String)> {
    let bytes = code.as_bytes();
    let mut found = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        let starts_name = (bytes[i].is_ascii_alphabetic() || bytes[i] == b'_')
            && !(i > 0 && is_ident(bytes[i - 1]) || i > 0 && bytes[i - 1] == b'.');
        if !starts_name {
            i += 1;
            continue;
        }
        let start = i;
        while i < bytes.len() && is_ident(bytes[i]) {
            i += 1;
        }
        if bytes.get(i) != Some(&b'[') {
            continue;
        }
        // The bracket that closes the index, counted on `code`: a `]` inside
        // a literal is blanked there, so it is never read as one.
        let mut open = 1;
        let mut end = i + 1;
        while open > 0 && end < bytes.len() {
            match bytes[end] {
                b'[' => open += 1,
                b']' => open -= 1,
                _ => {}
            }
            end += 1;
        }
        if open > 0 {
            // The index runs past the end of the line. A slice that spans
            // lines is clippy's to judge.
            break;
        }
        let close = end - 1;
        if let (Some(name), Some(index)) = (raw.get(start..i), raw.get(i + 1..close)) {
            found.push((name.to_string(), index.to_string()));
        }
        // The scan resumes inside the index, not past it: an index can hold a
        // slice of its own (`a[b[c..d]]`), and that one is a site too.
        i += 1;
    }
    found
}

/// The sites in one file that the baseline does not list, as `line: expr`.
fn offenders(path: &str, source: &str, baseline: &HashMap<&str, HashSet<&str>>) -> Vec<String> {
    let listed = baseline.get(path).cloned().unwrap_or_default();
    let mut mask = Mask::default();
    let raw: Vec<&str> = source.lines().collect();
    let lines: Vec<String> = raw.iter().map(|line| code_of(line, &mut mask)).collect();
    let mut scope: Option<Scope> = None;
    let mut depth: i64 = 0;
    let mut found = Vec::new();
    for (n, code) in lines.iter().enumerate() {
        if is_fn_header(code) {
            let mut signature = String::new();
            for line in lines.iter().skip(n).take(12) {
                signature.push_str(line);
                signature.push(' ');
                if line.contains('{') || line.contains(';') {
                    break;
                }
            }
            // A declaration without a body (`fn f(s: &str);`) claims nothing.
            scope = if signature.contains(';') && !code.contains('{') {
                None
            } else {
                Some(Scope {
                    certain: string_params(&signature),
                    at: depth,
                    opened: code.contains('{'),
                })
            };
        }
        if let Some(scope) = scope.as_mut() {
            string_lets(code, raw[n], &mut scope.certain);
            // A closure's own parameter: `.map(|s: &str| ..)`.
            scope.certain.extend(string_params(code));
            for (name, index) in range_slices(code, raw[n]) {
                let full = index.trim() == ".." || index.trim_start().starts_with("..=");
                if !scope.certain.contains(&name) || !index.contains("..") || full {
                    continue;
                }
                let site = format!("{name}[{index}]");
                if !listed.contains(site.as_str()) {
                    found.push(format!("{path}:{} {site}", n + 1));
                }
            }
        }
        let opens = code.matches('{').count() as i64;
        let closes = code.matches('}').count() as i64;
        depth += opens - closes;
        if let Some(scope) = scope.as_mut() {
            scope.opened |= opens > 0;
        }
        if scope
            .as_ref()
            .is_some_and(|scope| scope.opened && depth <= scope.at)
        {
            scope = None;
        }
    }
    found
}

fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(dir).expect("read a directory under src") {
        let path = entry.expect("a directory entry").path();
        if path.is_dir() {
            rust_files(&path, out);
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            out.push(path);
        }
    }
}

// ── the tree ────────────────────────────────────────────────────────────

#[test]
fn no_string_slice_outside_the_baseline() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let baseline = baseline_sites(BASELINE);
    let mut files = Vec::new();
    rust_files(&root.join("src"), &mut files);
    let mut found = Vec::new();
    for file in &files {
        let source = fs::read_to_string(file).expect("read a source file");
        let path = file
            .strip_prefix(root)
            .expect("every file sits under the crate")
            .to_string_lossy()
            .replace('\\', "/");
        found.extend(offenders(&path, &source, &baseline));
    }
    assert!(
        found.is_empty(),
        "a string is sliced by a byte range clippy's ratchet has not recorded. CI's Lint job \
         fails on it. Cut with the house idiom (`str::get`, `truncate_str`, or walking the \
         index back to a char boundary) or, when the index provably is a boundary, add the \
         site to scripts/byte-slice-baseline.txt:\n{}",
        found.join("\n")
    );
}

// ── the rule, on paper ──────────────────────────────────────────────────

/// What the guard reports for `source` when the baseline lists `listed`.
fn reports(path: &str, source: &str, listed: &[&str]) -> Vec<String> {
    let mut baseline: HashMap<&str, HashSet<&str>> = HashMap::new();
    baseline.insert(path, listed.iter().copied().collect());
    offenders(path, source, &baseline)
}

/// A line with every blank removed, so spacing is not what is under test.
fn solid(line: &str) -> String {
    line.chars().filter(|c| !c.is_whitespace()).collect()
}

#[test]
fn a_range_slice_of_a_certain_string_is_reported_with_its_line() {
    let found = reports(
        "src/a.rs",
        "fn cut(s: &str) -> &str {\n    &s[1..4]\n}\n",
        &[],
    );
    assert_eq!(found, vec!["src/a.rs:2 s[1..4]"]);
}

#[test]
fn every_way_a_range_is_written_is_caught() {
    let source =
        "fn cut(s: &str) -> &str {\n    &s[1..4];\n    &s[..4];\n    &s[4..];\n    &s[0..=1];\n}\n";
    let found = reports("src/a.rs", source, &[]);
    assert_eq!(
        found,
        vec![
            "src/a.rs:2 s[1..4]",
            "src/a.rs:3 s[..4]",
            "src/a.rs:4 s[4..]",
            "src/a.rs:5 s[0..=1]",
        ]
    );
}

#[test]
fn a_full_range_or_a_single_index_is_not_a_byte_slice() {
    let source = "fn cut(s: &str) -> &str {\n    &s[..];\n    &s[0];\n}\n";
    assert!(reports("src/a.rs", source, &[]).is_empty());
}

#[test]
fn a_site_the_ratchet_already_counts_is_left_to_the_ratchet() {
    let source = "fn cut(s: &str) -> &str {\n    &s[1..4]\n}\n";
    assert!(reports("src/a.rs", source, &["s[1..4]"]).is_empty());
    // The listing is per expression: a neighbor is not a listing.
    assert!(!reports("src/a.rs", source, &["s[1..5]"]).is_empty());
    // And per file: a listing under one path excuses nothing under another.
    let mut elsewhere: HashMap<&str, HashSet<&str>> = HashMap::new();
    elsewhere.insert("src/a.rs", ["s[1..4]"].into_iter().collect());
    assert_eq!(
        offenders("src/b.rs", source, &elsewhere),
        vec!["src/b.rs:2 s[1..4]"]
    );
}

#[test]
fn a_name_not_known_to_be_a_string_is_not_guessed() {
    let source = "fn cut(bytes: &[u8], n: usize, items: Vec<String>) -> &[u8] {\n    &bytes[1..4];\n    n[0..1];\n    items[0..1];\n}\n";
    assert!(reports("src/a.rs", source, &[]).is_empty());
}

#[test]
fn a_name_belongs_to_the_function_that_declares_it() {
    let source = concat!(
        "fn a(s: &str) -> &str {\n    s\n}\n",
        "fn b(s: &[u8]) -> &[u8] {\n    &s[1..4]\n}\n",
        "fn c(s: &str) -> &str {\n    &s[1..4]\n}\n",
    );
    assert_eq!(reports("src/a.rs", source, &[]), vec!["src/a.rs:8 s[1..4]"]);
}

#[test]
fn a_signature_split_over_lines_is_read_whole() {
    let source = "fn cut(\n    s: &str,\n) -> &str {\n    &s[1..4]\n}\n";
    assert_eq!(reports("src/a.rs", source, &[]), vec!["src/a.rs:4 s[1..4]"]);
}

#[test]
fn a_declaration_without_a_body_claims_nothing() {
    let source = "trait Cut {\n    fn cut(s: &str) -> &str;\n    fn other(s: &str);\n}\n";
    assert!(reports("src/a.rs", source, &[]).is_empty());
}

#[test]
fn a_closure_parameter_is_its_own_claim() {
    let source = "fn run() {\n    let first = |s: &str| &s[1..4];\n}\n";
    assert_eq!(reports("src/a.rs", source, &[]), vec!["src/a.rs:2 s[1..4]"]);
}

#[test]
fn a_string_made_by_a_certain_initializer_is_reported() {
    let source = concat!(
        "fn f() {\n",
        "    let a = format!(\"{{}}\", 1);\n",
        "    let b = \"abc\".to_string();\n",
        "    let c = include_str!(\"x.rs\");\n",
        "    let mut d: String = String::new();\n",
        "    let e = \"plain\";\n",
        "    let g = names.join(\"\\n\");\n",
        "    a[0..1]; b[0..1]; c[0..1]; d[0..1]; e[0..1]; g[0..1];\n",
        "}\n",
    );
    let found = reports("src/a.rs", source, &[]);
    assert_eq!(found.len(), 6, "{found:#?}");
    assert!(
        found.iter().all(|site| site.starts_with("src/a.rs:8 ")),
        "{found:#?}"
    );
}

#[test]
fn a_name_shadowed_into_something_else_stops_being_a_string() {
    let source = "fn f(s: &str) {\n    let s = s.as_bytes();\n    &s[1..4];\n}\n";
    assert!(reports("src/a.rs", source, &[]).is_empty());
}

#[test]
fn a_string_declared_any_other_way_is_left_to_clippy() {
    let source = concat!(
        "fn f(full: &str) -> String {\n",
        "    let head = match full.chars().next() {\n",
        "        Some(c) => c.to_string(),\n",
        "        None => String::new(),\n",
        "    };\n",
        "    head[0..1].to_string()\n",
        "}\n",
    );
    assert!(reports("src/a.rs", source, &[]).is_empty());
}

#[test]
fn a_commented_out_slice_is_not_code() {
    let source = "// fn cut(s: &str) -> &str { &s[1..4] }\n/* &s[1..4] */\nfn cut(s: &str) -> &str {\n    // &s[1..4]\n}\n";
    assert!(reports("src/a.rs", source, &[]).is_empty());
}

#[test]
fn brackets_inside_a_literal_do_not_close_a_function_early() {
    let source = "fn cut(s: &str) -> &str {\n    let mark = \"}][\";\n    &s[1..4]\n}\n";
    assert_eq!(reports("src/a.rs", source, &[]), vec!["src/a.rs:3 s[1..4]"]);
}

#[test]
fn a_raw_string_holds_its_quotes_and_braces_until_its_own_end() {
    let source = r##"fn cut(s: &str) -> &str {
    let doc = r#"{"a": "[b]"}"#;
    let after = "]";
    &s[1..4]
}
"##;
    assert_eq!(reports("src/a.rs", source, &[]), vec!["src/a.rs:4 s[1..4]"]);
}

#[test]
fn a_block_comment_that_spans_lines_stays_masked() {
    let source = "fn cut(s: &str) -> &str {\n    /* {\n    &s[1..4]\n    */\n    &s[4..]\n}\n";
    assert_eq!(reports("src/a.rs", source, &[]), vec!["src/a.rs:5 s[4..]"]);
}

#[test]
fn masking_blanks_what_is_not_code_and_keeps_every_byte_in_place() {
    let mut mask = Mask::default();
    let cases = [
        ("let a = 1; // }", "let a=1;"),
        ("let b = \"}\";", "let b=;"),
        ("let c = r#\"}\"#;", "let c=;"),
        ("let d = '}';", "let d=;"),
        ("let e = '\\u{41}';", "let e=;"),
        ("let f = /* } */ 1;", "let f=1;"),
        ("fn g(s: &'a str) -> &str { s }", "fn g(s:&'astr)->&str{s}"),
    ];
    for (line, code) in cases {
        let masked = code_of(line, &mut mask);
        assert_eq!(masked.len(), line.len(), "{line}");
        assert_eq!(solid(&masked), solid(code), "{line}");
        assert!(!mask.block && mask.raw == 0 && !mask.string, "{line}");
    }
}

#[test]
fn a_quote_opens_a_lifetime_or_a_character() {
    assert!(lifetime(b"'a str", 0));
    assert!(lifetime(b"&'static str", 1));
    assert!(!lifetime(b"'x'", 0));
    assert!(!lifetime(b"'\\n'", 0));
}

#[test]
fn a_string_type_is_known_by_its_spelling() {
    for ty in [
        "&str",
        "&'a str",
        "&'static str",
        "&String",
        "String",
        "std::string::String",
    ] {
        assert!(is_string_type(ty), "{ty}");
    }
    for ty in [
        "&[u8]",
        "&u8",
        "usize",
        "char",
        "strs",
        "Into<String>",
        "OsString",
        "Vec<String>",
        "Cow<'_, str>",
    ] {
        assert!(!is_string_type(ty), "{ty}");
    }
}

#[test]
fn a_signature_names_the_parameters_it_types_as_strings() {
    let names = string_params(
        "fn f(s: &str, n: usize, t: &String, u: &'a str, v: String, w: &[u8], x: Vec<String>) -> String {",
    );
    assert_eq!(
        names,
        HashSet::from(["s".to_string(), "t".into(), "u".into(), "v".into()])
    );
}

#[test]
fn a_fn_header_is_known_by_the_words_before_fn() {
    for line in [
        "fn f() {",
        "    pub fn f() {",
        "    pub(crate) async fn f() -> String {",
        "    unsafe extern       fn f() {",
        "    const unsafe fn f() {",
        // In two parts on purpose: the cooldown discipline scan reads this
        // file as text, and that attribute spelled whole inside a literal
        // reads to it as a real test.
        concat!("    #[", "test] fn f() {"),
    ] {
        assert!(is_fn_header(line), "{line}");
    }
    for line in [
        "    let f = 1;",
        "    type F = fn(i32) -> i32;",
        "    impl Fn(&str) for F {",
        "    let fn_name = 1;",
        "    .map(|s: &str| s.len())",
    ] {
        assert!(!is_fn_header(line), "{line}");
    }
}

#[test]
fn a_slice_is_found_by_its_base_not_by_a_field() {
    let line = "a[b..c] + x[0] + y[d] + p.q[r..s] + arr[i][j..k]";
    let found = range_slices(line, line);
    assert_eq!(
        found,
        vec![
            ("a".to_string(), "b..c".to_string()),
            ("x".to_string(), "0".to_string()),
            ("y".to_string(), "d".to_string()),
            ("arr".to_string(), "i".to_string()),
        ]
    );
}

#[test]
fn a_site_is_read_from_the_source_with_its_whole_index() {
    let source = concat!(
        "fn cut(text: &str, fences: &[(usize, usize)]) -> &str {\n",
        "    &text[..fences[0].1];\n",
        "    &text[..text.find(\"retry after\").unwrap_or(0)]\n",
        "}\n",
    );
    let sites = [
        "text[..fences[0].1]",
        "text[..text.find(\"retry after\").unwrap_or(0)]",
    ];
    assert_eq!(
        reports("src/a.rs", source, &[]),
        vec![
            "src/a.rs:2 text[..fences[0].1]",
            "src/a.rs:3 text[..text.find(\"retry after\").unwrap_or(0)]",
        ]
    );
    // Spelled the ratchet's way, each is the ratchet's own to count.
    assert!(reports("src/a.rs", source, &sites).is_empty());
}
