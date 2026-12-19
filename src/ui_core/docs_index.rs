//! The live docs search index: the site's own vocabulary, not a frozen
//! keyword list (#3471).
//!
//! The compiled catalogue in [`super::docs`] answers instantly and offline,
//! but its keywords are hand-written, so a query phrased outside them misses
//! ("remote access" found nothing while the docs' own text says "remote").
//! The docs site publishes a full mdBook search index built from that text.
//! This module fetches it in the background, caches it, and answers
//! section-level queries through the exact pipeline that built it.
//!
//! Parity is the whole game: mdBook builds the index with elasticlunr-rs
//! 3.1.0, so the query side runs the same crate's English trimmer, stopword
//! filter and stemmer. The stored stem of "remote" is "remot"; without the
//! same stemmer a query can never reach it.
//!
//! The crate's `Index` cannot answer queries (no `search()`, private
//! stores), so the JSON is parsed into the private structs below, whose
//! shape was verified against the live `searchindex-f874eefc.js` on
//! 2026-12-19: a `JSON.parse('...')` wrapper around `doc_urls`,
//! `search_options`, `results_options` and an inner elasticlunr index
//! (per-field tries plus a documentStore with each section's title and
//! breadcrumbs).
//!
//! Every failure path is silent: no index loaded means the catalogue alone
//! answers, exactly the behavior before this module existed.

use std::collections::HashMap;
use std::sync::{Arc, OnceLock, RwLock};

use elasticlunr::lang::{self, English};
use elasticlunr::Language;
use serde::Deserialize;

/// One section the live index matched. The path is the sitemap's spelling
/// (leading slash, fragment kept) so `super::docs::url` composes it and the
/// row deep-links to the exact section, not just the page.
#[derive(Clone, Debug)]
pub struct DocsHit {
    pub path: String,
    pub title: String,
    pub breadcrumbs: String,
    /// Sum of tf * field boost across the query's stems. Orders the hits;
    /// the palette turns the rank into its own score band.
    pub score: f64,
}

/// The wrapper mdBook publishes around the index itself.
#[derive(Deserialize)]
struct RawWrapper {
    doc_urls: Vec<String>,
    search_options: SearchOptions,
    results_options: ResultsOptions,
    index: RawIndex,
}

#[derive(Deserialize)]
struct SearchOptions {
    /// "OR" unions the query's stems, "AND" intersects them. The site
    /// publishes OR; both are honored so a redeploy cannot break queries.
    #[serde(rename = "bool")]
    bool_mode: String,
    /// true walks every descendant of a matched prefix, so "rem" finds
    /// "remot". The site publishes true.
    expand: bool,
    /// Per-field score boosts: title 2, breadcrumbs 2, body 1.
    fields: HashMap<String, f64>,
}

#[derive(Deserialize)]
struct ResultsOptions {
    limit_results: usize,
}

/// The inner elasticlunr index. Only the fields the query side reads are
/// kept; serde drops the rest (pipeline, version, ref, docInfo, body text).
#[derive(Deserialize)]
struct RawIndex {
    lang: String,
    /// One trie per field: title, body, breadcrumbs.
    index: HashMap<String, FieldTrie>,
    #[serde(rename = "documentStore")]
    document_store: DocumentStore,
}

#[derive(Deserialize)]
struct FieldTrie {
    root: TrieNode,
}

/// A trie node: the documents whose stem ends exactly here, and one child
/// per next character. Deserialized by hand because the format mixes
/// metadata keys (`docs`, `df`) with character keys in one object: a
/// `flatten` map would try to parse `df`'s number as a child node and fail.
#[derive(Default)]
struct TrieNode {
    docs: HashMap<String, Tf>,
    children: HashMap<String, TrieNode>,
}

impl<'de> Deserialize<'de> for TrieNode {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        use serde::de::Error;
        let raw = HashMap::<String, serde_json::Value>::deserialize(d)?;
        let mut node = Self::default();
        for (key, value) in raw {
            match key.as_str() {
                "docs" => {
                    node.docs = serde_json::from_value(value).map_err(D::Error::custom)?;
                }
                // Document frequency: the site's scorer ranks on tf alone,
                // so the query side never reads it. Consumed, not kept.
                "df" => {}
                _ => {
                    let child = serde_json::from_value(value).map_err(D::Error::custom)?;
                    node.children.insert(key, child);
                }
            }
        }
        Ok(node)
    }
}

#[derive(Deserialize)]
struct Tf {
    tf: f64,
}

#[derive(Deserialize)]
struct DocumentStore {
    /// Section text by doc id. The body is deliberately not kept: the row
    /// renders title and breadcrumbs, and 863 bodies are megabytes of RAM
    /// for a teaser nobody asked for.
    docs: HashMap<String, DocText>,
}

#[derive(Deserialize)]
struct DocText {
    title: String,
    breadcrumbs: String,
}

/// A parsed index, ready to answer queries. `source_name` is the hashed
/// filename it came from, so a refresh skips the download while the site
/// publishes the same hash.
pub struct DocsIndex {
    source_name: String,
    doc_urls: Vec<String>,
    options: SearchOptions,
    limit: usize,
    inner: RawIndex,
}

impl DocsIndex {
    /// Parse the site's published bundle: the `JSON.parse('...')` wrapper,
    /// its JS string escapes, then the index JSON. Any malformed step is
    /// `None`, which the caller answers with the catalogue alone.
    pub fn parse(bundle_js: &str, source_name: &str) -> Option<Self> {
        let json = extract_json(bundle_js)?;
        let raw: RawWrapper = serde_json::from_str(&json).ok()?;
        Some(Self {
            source_name: source_name.to_string(),
            doc_urls: raw.doc_urls,
            options: raw.search_options,
            limit: raw.results_options.limit_results,
            inner: raw.index,
        })
    }

    /// The hashed filename this index was parsed from.
    pub fn source_name(&self) -> &str {
        &self.source_name
    }
}

/// The bundle is `window.search = Object.assign(window.search,
/// JSON.parse('...'));`. Take the payload between the wrapper's quotes.
fn extract_json(js: &str) -> Option<String> {
    const OPEN: &str = "JSON.parse('";
    let start = js.find(OPEN)? + OPEN.len();
    let rest = &js[start..];
    let end = rest.rfind("')")?;
    Some(unescape_js(&rest[..end]))
}

/// Evaluate the JS single-quoted string literal the way the browser does
/// before `JSON.parse` sees it: wrapper escapes (`\\`, `\'`, `\uXXXX`,
/// control shorthands) become characters, JSON's own escapes survive for
/// serde. Surrogate pairs combine, so an emoji in a section title lands as
/// one char, not two broken halves.
fn unescape_js(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some('r') => out.push('\r'),
            Some('b') => out.push('\u{8}'),
            Some('f') => out.push('\u{c}'),
            Some('v') => out.push('\u{b}'),
            Some('0') => out.push('\0'),
            Some('x') => {
                if let Some(c) = hex_value(&mut chars, 2).and_then(char::from_u32) {
                    out.push(c);
                }
            }
            Some('u') => {
                if let Some(v) = hex_value(&mut chars, 4) {
                    if (0xd800..=0xdbff).contains(&v) {
                        // A high surrogate: combine with a following low
                        // one, or degrade to the replacement char. Rust
                        // chars are scalar values, so a lone surrogate
                        // cannot survive as itself.
                        match surrogate_pair(v, &mut chars) {
                            Some(ch) => out.push(ch),
                            None => out.push('\u{fffd}'),
                        }
                    } else if let Some(c) = char::from_u32(v) {
                        out.push(c);
                    }
                }
            }
            Some('\n') => {} // line continuation
            Some(other) => out.push(other),
            None => out.push('\\'),
        }
    }
    out
}

/// A high surrogate followed by `\uDC00`-`\uDFFF` is one code point. The
/// iterator is only advanced when the pair actually combines.
fn surrogate_pair(high: u32, chars: &mut std::iter::Peekable<std::str::Chars<'_>>) -> Option<char> {
    if chars.peek() != Some(&'\\') {
        return None;
    }
    let mut clone = chars.clone();
    clone.next();
    if clone.next() != Some('u') {
        return None;
    }
    let low = hex_value(&mut clone, 4)?;
    if !(0xdc00..=0xdfff).contains(&low) {
        return None;
    }
    let combined = 0x10000 + ((high - 0xd800) << 10) + (low - 0xdc00);
    let ch = char::from_u32(combined)?;
    *chars = clone;
    Some(ch)
}

/// The raw code unit behind an `\xXX` or `\uXXXX` escape. Surrogates are
/// valid code units, so this stays `u32`: `char::from_u32` would reject
/// them before the pairing logic ever runs.
fn hex_value(chars: &mut std::iter::Peekable<std::str::Chars<'_>>, n: usize) -> Option<u32> {
    let mut v = 0u32;
    for _ in 0..n {
        v = v * 16 + chars.next()?.to_digit(16)?;
    }
    Some(v)
}

impl DocsIndex {
    /// Answer a query the way the site's own searcher does: tokenize and
    /// stem with the index's language pipeline, walk each field's trie,
    /// expand prefixes when the index says so, score tf * boost, union or
    /// intersect per the bool mode, cap at the published limit.
    pub fn search(&self, query: &str) -> Vec<DocsHit> {
        let language: Box<dyn Language> =
            lang::from_name(&self.inner.lang).unwrap_or_else(|| Box::new(English::new()));
        let mut stems = language.make_pipeline().run(language.tokenize(query));
        // A repeated word is one clause, not double evidence. Sorting also
        // makes the score accumulation order deterministic.
        stems.sort();
        stems.dedup();
        if stems.is_empty() {
            return Vec::new();
        }
        let intersect = self.options.bool_mode.eq_ignore_ascii_case("AND");
        let mut total: HashMap<&str, f64> = HashMap::new();
        for (i, stem) in stems.iter().enumerate() {
            let mut per: HashMap<&str, f64> = HashMap::new();
            for (field, trie) in &self.inner.index {
                let boost = self.options.fields.get(field).copied().unwrap_or(1.0);
                let Some(node) = walk(&trie.root, stem) else {
                    continue;
                };
                if self.options.expand {
                    collect(node, &mut per, boost);
                } else {
                    add_docs(node, &mut per, boost);
                }
            }
            if intersect && i > 0 {
                total.retain(|id, score| match per.get(id) {
                    Some(add) => {
                        *score += add;
                        true
                    }
                    None => false,
                });
            } else {
                for (id, score) in per {
                    *total.entry(id).or_insert(0.0) += score;
                }
            }
        }
        let mut ranked: Vec<(&str, f64)> = total.into_iter().collect();
        ranked.sort_by(|a, b| {
            b.1.total_cmp(&a.1)
                .then_with(|| a.0.parse::<usize>().cmp(&b.0.parse::<usize>()))
        });
        ranked.truncate(self.limit);
        ranked
            .into_iter()
            .filter_map(|(id, score)| {
                let url = self.doc_urls.get(id.parse::<usize>().ok()?)?;
                let text = self.inner.document_store.docs.get(id)?;
                Some(DocsHit {
                    path: format!("/{}", url.trim_start_matches('/')),
                    title: text.title.clone(),
                    breadcrumbs: text.breadcrumbs.clone(),
                    score,
                })
            })
            .collect()
    }
}

/// Walk the trie to the node a stem ends at, or `None` when no stored stem
/// carries the prefix.
fn walk<'a>(node: &'a TrieNode, stem: &str) -> Option<&'a TrieNode> {
    let mut cur = node;
    for ch in stem.chars() {
        cur = cur.children.get(&ch.to_string())?;
    }
    Some(cur)
}

fn add_docs<'a>(node: &'a TrieNode, out: &mut HashMap<&'a str, f64>, boost: f64) {
    for (id, tf) in &node.docs {
        *out.entry(id.as_str()).or_insert(0.0) += tf.tf * boost;
    }
}

/// The node and every descendant: prefix expansion, so a query stem that is
/// shorter than the stored one still finds it.
fn collect<'a>(node: &'a TrieNode, out: &mut HashMap<&'a str, f64>, boost: f64) {
    add_docs(node, out, boost);
    for child in node.children.values() {
        collect(child, out, boost);
    }
}

/// The loaded index, shared by both frontends' palettes. Queries read it
/// synchronously; the background refresh swaps it. A poisoned lock reads as
/// no index, which is the catalogue-only fallback, never a panic.
static LIVE: OnceLock<RwLock<Option<Arc<DocsIndex>>>> = OnceLock::new();

fn live() -> &'static RwLock<Option<Arc<DocsIndex>>> {
    LIVE.get_or_init(|| RwLock::new(None))
}

/// The index currently answering queries, if one is loaded.
pub fn loaded() -> Option<Arc<DocsIndex>> {
    live().read().ok().and_then(|guard| guard.clone())
}

/// Swap the loaded index. `None` returns the card to catalogue-only.
pub fn set_loaded(index: Option<Arc<DocsIndex>>) {
    if let Ok(mut guard) = live().write() {
        *guard = index;
    }
}

/// Query the loaded index. No index, no hits: the caller's catalogue tier
/// is the fallback and needs no error path.
pub fn search(query: &str) -> Vec<DocsHit> {
    loaded().map(|index| index.search(query)).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

    /// Insert one (stem, doc, tf) leaf into a trie Value, creating the
    /// character nodes on the way, in the live format.
    fn insert(node: &mut Value, stem: &str, id: &str, tf: f64) {
        match stem.chars().next() {
            None => node["docs"][id] = json!({ "tf": tf }),
            Some(ch) => {
                let key = ch.to_string();
                insert(&mut node[key.clone()], &stem[ch.len_utf8()..], id, tf);
            }
        }
    }

    fn trie(leaves: &[(&str, &str, f64)]) -> Value {
        let mut root = json!({ "docs": {} });
        for (stem, id, tf) in leaves {
            insert(&mut root, stem, id, tf);
        }
        root
    }

    /// A miniature index in the exact shape verified against the live
    /// bundle: three sections, stemmed leaves, boosts, OR, expand.
    fn fixture_value() -> Value {
        json!({
            "results_options": { "limit_results": 20, "teaser_word_count": 30 },
            "search_options": {
                "bool": "OR",
                "expand": true,
                "fields": { "title": 2.0, "body": 1.0, "breadcrumbs": 2.0 }
            },
            "doc_urls": [
                "features/desktop-app.html#remote-crabs",
                "features/a2a.html#connecting-two-agents",
                "index.html"
            ],
            "index": {
                "version": "0.9.5",
                "lang": "English",
                "ref": "id",
                "pipeline": ["trimmer", "stopWordFilter", "stemmer"],
                "fields": ["title", "body", "breadcrumbs"],
                "index": {
                    "title": { "root": trie(&[("remot", "0", 1.0), ("connect", "1", 1.0)]) },
                    "body": { "root": trie(&[
                        ("remot", "0", 1.0),
                        ("access", "0", 0.5),
                        ("connect", "1", 1.0),
                        ("pair", "2", 1.0)
                    ]) },
                    "breadcrumbs": { "root": trie(&[]) }
                },
                "documentStore": {
                    "save": true,
                    "length": 3,
                    "docs": {
                        "0": { "id": "0", "title": "Remote crabs",
                               "breadcrumbs": "Desktop App > Remote crabs", "body": "ignored" },
                        "1": { "id": "1", "title": "Connecting two agents",
                               "breadcrumbs": "A2A", "body": "ignored" },
                        "2": { "id": "2", "title": "Introduction",
                               "breadcrumbs": "OpenCrabs", "body": "ignored" }
                    },
                    "docInfo": {}
                }
            }
        })
    }

    /// Wrap JSON the way the site publishes it, escaping for the JS
    /// single-quoted string literal.
    fn bundle(json: &str) -> String {
        format!(
            "window.search = Object.assign(window.search, JSON.parse('{}'));",
            json.replace('\\', "\\\\").replace('\'', "\\'")
        )
    }

    fn fixture() -> DocsIndex {
        DocsIndex::parse(&bundle(&fixture_value().to_string()), "searchindex-test.js")
            .expect("fixture parses")
    }

    fn from_value(v: Value) -> DocsIndex {
        DocsIndex::parse(&bundle(&v.to_string()), "searchindex-test.js").expect("parses")
    }

    /// The issue's repro: the catalogue has no "remote" keyword, the live
    /// index must find the exact section.
    #[test]
    fn remote_access_finds_the_section_the_catalogue_misses() {
        let hits = fixture().search("remote access");
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].path, "/features/desktop-app.html#remote-crabs");
        assert_eq!(hits[0].title, "Remote crabs");
        assert_eq!(hits[0].breadcrumbs, "Desktop App > Remote crabs");
    }

    #[test]
    fn the_query_side_stems_and_lowercases_like_the_builder() {
        let index = fixture();
        // "remotes" stems to the stored "remot"; case never matters.
        assert_eq!(index.search("REMOTES")[0].path, hits_remote()[0].path);
        // "connecting" stems to "connect".
        let hits = index.search("Connecting");
        assert_eq!(hits[0].path, "/features/a2a.html#connecting-two-agents");
    }

    fn hits_remote() -> Vec<DocsHit> {
        fixture().search("remot")
    }

    #[test]
    fn prefix_expansion_walks_descendants() {
        // "rem" is not a stored stem, but expand:true reaches "remot".
        let hits = fixture().search("rem");
        assert_eq!(hits[0].path, "/features/desktop-app.html#remote-crabs");
    }

    #[test]
    fn stopwords_and_empty_queries_answer_nothing() {
        let index = fixture();
        assert!(index.search("the").is_empty());
        assert!(index.search("").is_empty());
        assert!(index.search("   ").is_empty());
    }

    #[test]
    fn or_unions_the_stems() {
        let hits = fixture().search("remot connect");
        assert_eq!(hits.len(), 2);
        assert!(hits.iter().any(|h| h.path.ends_with("#remote-crabs")));
        assert!(hits.iter().any(|h| h.path.ends_with("#connecting-two-agents")));
    }

    #[test]
    fn and_intersects_the_stems() {
        let v = {
            let mut v = fixture_value();
            v["search_options"]["bool"] = json!("AND");
            v
        };
        let index = from_value(v);
        assert!(index.search("remot connect").is_empty());
        assert_eq!(index.search("remot access").len(), 1);
    }

    #[test]
    fn a_title_match_outranks_a_body_only_match() {
        let mut v = fixture_value();
        v["index"]["index"]["title"]["root"] = trie(&[("alpha", "1", 1.0)]);
        v["index"]["index"]["body"]["root"] =
            trie(&[("alpha", "0", 1.0), ("alpha", "2", 1.0)]);
        let hits = from_value(v).search("alpha");
        assert_eq!(hits.len(), 3);
        assert_eq!(hits[0].path, "/features/a2a.html#connecting-two-agents");
        assert!(hits[0].score > hits[1].score);
    }

    #[test]
    fn the_published_limit_caps_the_hits() {
        let mut v = fixture_value();
        v["results_options"]["limit_results"] = json!(1);
        let hits = from_value(v).search("remot connect pair");
        assert_eq!(hits.len(), 1);
    }

    #[test]
    fn no_loaded_index_means_no_hits_not_an_error() {
        set_loaded(None);
        assert!(search("remote access").is_empty());
    }

    #[test]
    fn a_corrupt_bundle_parses_to_none() {
        assert!(DocsIndex::parse("not a bundle at all", "x.js").is_none());
        assert!(DocsIndex::parse(&bundle("{broken json"), "x.js").is_none());
        // Valid wrapper, missing the inner index: still None, never a panic.
        assert!(DocsIndex::parse(&bundle(r#"{"doc_urls":[]}"#), "x.js").is_none());
    }

    #[test]
    fn js_string_escapes_evaluate_like_the_browser() {
        assert_eq!(unescape_js(r"a\'b\\c"), "a'b\\c");
        assert_eq!(unescape_js(r"\u00e2"), "\u{e2}");
        assert_eq!(unescape_js(r"\n\t\r"), "\n\t\r");
        assert_eq!(unescape_js(r"\x41"), "A");
        // A surrogate pair is one crab, not two broken halves.
        assert_eq!(unescape_js(r"\ud83e\udd80"), "\u{1f980}");
        // A lone surrogate cannot be a Rust char: it degrades to the
        // replacement char and the text after it survives.
        assert_eq!(unescape_js(r"\ud83eA"), "\u{fffd}A");
    }

    #[test]
    fn an_apostrophe_title_survives_the_wrapper_round_trip() {
        let mut v = fixture_value();
        v["index"]["documentStore"]["docs"]["0"]["title"] = json!("Remote's crabs");
        let index = from_value(v);
        assert_eq!(index.search("remote")[0].title, "Remote's crabs");
    }

    #[test]
    fn the_source_name_rides_along_for_the_hash_skip() {
        assert_eq!(fixture().source_name(), "searchindex-test.js");
    }
}