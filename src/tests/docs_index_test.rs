//! Live mdBook docs index: parse, query parity and the fetch helpers (#3471).
//!
//! The fixture mirrors the shape verified against the live bundle
//! (searchindex-f874eefc.js): elasticlunr 0.9.5, section-level doc_urls,
//! boosts title 2 / breadcrumbs 2 / body 1, OR, expand true.

use crate::tests::DOCS_INDEX_LIVE_LOCK;
use crate::ui_core::docs::DOCS_BASE;
use crate::ui_core::docs_index::{
    DocsHit, DocsIndex, hash_unchanged, load_cached, parse_seeker_html, resolve_index_url, search,
    set_loaded, unescape_js,
};
use crate::ui_core::remote_cache;
use serde_json::{Value, json};
use std::path::Path;

/// Insert one (stem, doc, tf) leaf into a trie Value, creating the
/// character nodes on the way, in the live format.
fn insert(node: &mut Value, stem: &str, id: &str, tf: f64) {
    match stem.chars().next() {
        None => node["docs"][id] = json!({ "tf": tf }),
        Some(ch) => {
            let key = ch.to_string();
            let tail = stem.get(ch.len_utf8()..).unwrap_or("");
            insert(&mut node[key.clone()], tail, id, tf);
        }
    }
}

fn trie(leaves: &[(&str, &str, f64)]) -> Value {
    let mut root = json!({ "docs": {} });
    for (stem, id, tf) in leaves {
        insert(&mut root, stem, id, *tf);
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

fn hits_remote() -> Vec<DocsHit> {
    fixture().search("remot")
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
    assert!(
        hits.iter()
            .any(|h| h.path.ends_with("#connecting-two-agents"))
    );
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
    v["index"]["index"]["body"]["root"] = trie(&[("alpha", "0", 1.0), ("alpha", "2", 1.0)]);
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
    let _lock = DOCS_INDEX_LIVE_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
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

#[test]
fn the_hash_skip_compares_filenames_not_contents() {
    let index = fixture();
    assert!(hash_unchanged(Some(&index), "searchindex-test.js"));
    assert!(!hash_unchanged(Some(&index), "searchindex-newhash.js"));
    assert!(!hash_unchanged(None, "searchindex-test.js"));
}

#[test]
fn the_page_names_the_bundle_in_either_quote_style() {
    let html = r#"<script>window.path_to_searchindex_js = "../searchindex-f874eefc.js";</script>"#;
    assert_eq!(
        parse_seeker_html(html).as_deref(),
        Some("../searchindex-f874eefc.js")
    );
    let html = "var path_to_searchindex_js = 'searchindex-abc123.js';";
    assert_eq!(
        parse_seeker_html(html).as_deref(),
        Some("searchindex-abc123.js")
    );
    assert_eq!(parse_seeker_html("<html>no variable here</html>"), None);
    assert_eq!(parse_seeker_html("path_to_searchindex_js = 42;"), None);
}

#[test]
fn the_index_path_resolves_like_the_browser() {
    let page = "https://docs.opencrabs.com/features/seeker.html";
    assert_eq!(
        resolve_index_url(page, "../searchindex-f874eefc.js").as_deref(),
        Some("https://docs.opencrabs.com/searchindex-f874eefc.js")
    );
    assert_eq!(
        resolve_index_url(page, "./searchindex.js").as_deref(),
        Some("https://docs.opencrabs.com/features/searchindex.js")
    );
    assert_eq!(
        resolve_index_url(page, "searchindex.js").as_deref(),
        Some("https://docs.opencrabs.com/features/searchindex.js")
    );
    assert_eq!(
        resolve_index_url(page, "/searchindex.js").as_deref(),
        Some("https://docs.opencrabs.com/searchindex.js")
    );
    assert_eq!(
        resolve_index_url(page, "https://cdn.example.com/searchindex.js").as_deref(),
        Some("https://cdn.example.com/searchindex.js")
    );
    // ".." above the root stays at the root, never a broken URL.
    assert_eq!(
        resolve_index_url(page, "../../../searchindex.js").as_deref(),
        Some("https://docs.opencrabs.com/searchindex.js")
    );
}

#[test]
fn the_disk_cache_loads_and_corruption_falls_through() {
    let home = tempfile::tempdir().expect("tempdir");
    let name = "searchindex-test.js";
    // Missing cache: None, so the refresh downloads.
    assert!(load_cached(home.path(), name).is_none());
    // A stored bundle loads and carries its hash name.
    remote_cache::store(
        home.path(),
        DOCS_BASE,
        Path::new(name),
        bundle(&fixture_value().to_string()).as_bytes(),
    )
    .expect("store");
    let index = load_cached(home.path(), name).expect("cached bundle parses");
    assert_eq!(index.source_name(), name);
    assert_eq!(
        index.search("remote access")[0].path,
        "/features/desktop-app.html#remote-crabs"
    );
    // A corrupt file is None, so the refresh re-downloads instead of
    // serving garbage.
    let path = remote_cache::cache_path(home.path(), DOCS_BASE, Path::new(name));
    std::fs::write(&path, b"corrupted").expect("overwrite");
    assert!(load_cached(home.path(), name).is_none());
}
