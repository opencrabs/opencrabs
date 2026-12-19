//! Seeker live docs merge (#3471): the card-level wiring of the live index.
//!
//! The index-level "remote access" repro lives in docs_index_test.rs. Here
//! the fixture's only stem is nonsense ("zqxv") no other test types, so
//! holding the LIVE global cannot leak hits into concurrent palette tests.
//! Every writer of that global takes DOCS_INDEX_LIVE_LOCK.

use crate::tests::DOCS_INDEX_LIVE_LOCK;
use crate::ui_core::docs_index::{self, DocsIndex};
use crate::ui_core::palette::{
    LIVE_DOCS_MAX, PaletteAction, PaletteItem, PaletteKind, PaletteRow, PaletteState, PickFor,
    Surface,
};
use std::sync::Arc;

/// A docs row the query cannot match, standing in for the catalogue.
fn unrelated_docs_row() -> PaletteItem {
    PaletteItem::new(
        "Unrelated",
        "",
        PaletteKind::Docs,
        PaletteAction::OpenSurface(Surface::Help),
    )
}

/// A miniature live index in the verified bundle shape. `count` sections
/// share the one nonsense stem, which makes the cap testable.
fn live_fixture(count: usize) -> Arc<DocsIndex> {
    let mut leaf = serde_json::json!({ "docs": {} });
    let mut docs = serde_json::Map::new();
    let mut urls = Vec::new();
    for i in 0..count {
        leaf["docs"][i.to_string()] = serde_json::json!({ "tf": 1.0 });
        docs.insert(
            i.to_string(),
            serde_json::json!({
                "id": i.to_string(),
                "title": format!("Section {i}"),
                "breadcrumbs": "Live",
                "body": ""
            }),
        );
        urls.push(format!("features/page-{i}.html#section-{i}"));
    }
    // The trie chain z-q-x-v, built with explicit inserts so no macro
    // key ambiguity can silently rename a node.
    let mut root = leaf;
    for ch in ["v", "x", "q", "z"] {
        let mut parent = serde_json::Map::new();
        parent.insert(ch.to_string(), root);
        root = serde_json::Value::Object(parent);
    }
    let value = serde_json::json!({
        "results_options": { "limit_results": 20 },
        "search_options": {
            "bool": "OR", "expand": true,
            "fields": { "title": 2.0, "body": 1.0, "breadcrumbs": 2.0 }
        },
        "doc_urls": urls,
        "index": {
            "version": "0.9.5", "lang": "English", "ref": "id",
            "pipeline": ["trimmer", "stopWordFilter", "stemmer"],
            "fields": ["title", "body", "breadcrumbs"],
            "index": {
                "title": { "root": root },
                "body": { "root": { "docs": {} } },
                "breadcrumbs": { "root": { "docs": {} } }
            },
            "documentStore": {
                "save": true, "length": count, "docs": docs, "docInfo": {}
            }
        }
    });
    let bundle = format!(
        "window.search = Object.assign(window.search, JSON.parse('{}'));",
        value.to_string().replace('\\', "\\\\").replace('\'', "\\'")
    );
    Arc::new(DocsIndex::parse(&bundle, "searchindex-palette-test.js").expect("live fixture parses"))
}

/// The issue's repro at the card level: a query the catalogue misses
/// grows a live section row that deep-links to the exact section.
#[test]
fn a_live_section_row_answers_a_query_the_catalogue_misses() {
    let _lock = DOCS_INDEX_LIVE_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    docs_index::set_loaded(Some(live_fixture(1)));
    let mut state = PaletteState::new(vec![unrelated_docs_row()]);
    state.insert_text("zqxv");
    let rows = state.visible();
    docs_index::set_loaded(None);
    assert_eq!(rows.len(), 1, "only the live section answers: {rows:?}");
    assert_eq!(rows[0].item.kind, PaletteKind::Docs);
    assert_eq!(
        rows[0].item.action,
        PaletteAction::OpenDocs("/features/page-0.html#section-0".to_string())
    );
    assert_eq!(rows[0].item.subtitle, "Live");
    // Keyword band floor: above subtitle matches, below a title match.
    assert!(
        (700..1000).contains(&rows[0].score),
        "score {}",
        rows[0].score
    );
}

/// A catalogue row already carrying the same URL is not duplicated.
#[test]
fn a_live_hit_already_in_the_catalogue_is_not_duplicated() {
    let _lock = DOCS_INDEX_LIVE_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    docs_index::set_loaded(Some(live_fixture(1)));
    let catalogue = PaletteItem::new(
        "Section 0",
        "",
        PaletteKind::Docs,
        PaletteAction::OpenDocs("/features/page-0.html#section-0".to_string()),
    )
    .with_keywords("zqxv");
    let mut state = PaletteState::new(vec![catalogue]);
    state.insert_text("zqxv");
    let rows = state.visible();
    docs_index::set_loaded(None);
    assert_eq!(rows.len(), 1, "the same URL prints once: {rows:?}");
    assert_eq!(rows[0].item.title, "Section 0");
}

/// The site answers with up to 20 hits; the card keeps the best few,
/// best rank first.
#[test]
fn the_merge_caps_live_rows() {
    let _lock = DOCS_INDEX_LIVE_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    docs_index::set_loaded(Some(live_fixture(12)));
    let mut state = PaletteState::new(Vec::new());
    state.insert_text("zqxv");
    let rows = state.visible();
    docs_index::set_loaded(None);
    assert_eq!(rows.len(), LIVE_DOCS_MAX);
    assert_eq!(
        rows[0].item.action,
        PaletteAction::OpenDocs("/features/page-0.html#section-0".to_string())
    );
    assert!(rows[0].score > rows[LIVE_DOCS_MAX - 1].score);
}

/// No index loaded: the card is exactly the offline card, miss row and
/// all. The fallback needs no error path.
#[test]
fn no_index_leaves_the_offline_card_untouched() {
    let _lock = DOCS_INDEX_LIVE_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    docs_index::set_loaded(None);
    let mut state = PaletteState::new(vec![unrelated_docs_row()]);
    state.insert_text("zqxv");
    let rows = state.visible();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].item.kind, PaletteKind::Ask);
}

/// Picker mode, a pressed non-Docs chip and the idle field never grow
/// live rows; the Docs chip does.
#[test]
fn the_merge_respects_the_card_mode() {
    let _lock = DOCS_INDEX_LIVE_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    docs_index::set_loaded(Some(live_fixture(1)));
    let has_live = |rows: &[PaletteRow]| {
        rows.iter()
            .any(|r| matches!(r.item.action, PaletteAction::OpenDocs(_)))
    };
    // Idle: no query, no merge.
    assert!(!has_live(&PaletteState::new(Vec::new()).visible()));
    // Picker: conversations only.
    let mut picker = PaletteState::picking(PickFor::NewTopic, Vec::new());
    picker.insert_text("zqxv");
    assert!(!has_live(&picker.visible()));
    // A pressed Command chip drops docs entirely.
    let mut chip = PaletteState::new(Vec::new());
    chip.set_kind_filter(Some(PaletteKind::Command));
    chip.insert_text("zqxv");
    assert!(!has_live(&chip.visible()));
    // The Docs chip keeps them.
    let mut docs_chip = PaletteState::new(Vec::new());
    docs_chip.set_kind_filter(Some(PaletteKind::Docs));
    docs_chip.insert_text("zqxv");
    let rows = docs_chip.visible();
    docs_index::set_loaded(None);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].item.kind, PaletteKind::Docs);
}

/// A live hit shares the catalogue's score bands: its floor beats a
/// subtitle-only catalogue match, and the sort orders them that way.
#[test]
fn live_hits_share_the_catalogue_score_bands() {
    let _lock = DOCS_INDEX_LIVE_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    docs_index::set_loaded(Some(live_fixture(1)));
    let subtitle_only = PaletteItem::new(
        "Unrelated",
        "zqxv",
        PaletteKind::Docs,
        PaletteAction::OpenSurface(Surface::Help),
    );
    let mut state = PaletteState::new(vec![subtitle_only]);
    state.insert_text("zqxv");
    let rows = state.visible();
    docs_index::set_loaded(None);
    assert_eq!(rows.len(), 2);
    assert!(matches!(rows[0].item.action, PaletteAction::OpenDocs(_)));
    assert!(rows[0].score > rows[1].score);
}
