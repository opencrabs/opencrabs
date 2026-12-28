//! Regression pins for the code-graph decision brief (2026-12-23):
//! implementor lookup answers from `impl Trait for Type` rows, identifiers
//! keep their casing and `::` path through the structural router, and
//! rendered line numbers are one-based.
//!
//! Deliberately built only on the unchanged API surface (`index_file_sync_keyed`,
//! `detect_structural_query`, `search_symbol_graph`) so each assertion fails
//! BEHAVIOURALLY on the pre-fix tree instead of at compile time.

#![cfg(feature = "code-graph")]

use crate::memory::COLLECTION_EXTERNAL;
use crate::memory::db::Store;
use crate::memory::index::index_file_sync_keyed;
use crate::memory::search::{detect_structural_query, search_symbol_graph};
use tempfile::TempDir;

/// One-based lines of `SHAPES`: trait 1, struct Circle 4, impl Drawable 5-7,
/// impl Debug 8-12, fn drawable 13. Tree-sitter rows are these minus one.
const SHAPES: &str = "\
trait Drawable {
    fn draw(&self);
}
struct Circle;
impl Drawable for Circle {
    fn draw(&self) {}
}
impl std::fmt::Debug for Circle {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        Ok(())
    }
}
fn drawable() {}
";

/// `render` calls `drawable` on line 2 (tree-sitter row 1).
const CALLER: &str = "\
fn render() {
    drawable();
}
";

fn indexed_store() -> (TempDir, Store) {
    let temp = TempDir::new().unwrap();
    let store = Store::open(&temp.path().join("graph.db")).unwrap();
    store.ensure_symbol_tables().unwrap();
    assert!(
        index_file_sync_keyed(&store, COLLECTION_EXTERNAL, "/fixture/shapes.rs", SHAPES).unwrap()
    );
    assert!(
        index_file_sync_keyed(&store, COLLECTION_EXTERNAL, "/fixture/caller.rs", CALLER).unwrap()
    );
    (temp, store)
}

/// Route a natural-language query through the structural router and return
/// (path, snippet) pairs for the rendered listing.
fn run(query: &str, store: &Store) -> Vec<(String, String)> {
    let (kind, symbol) = detect_structural_query(query)
        .unwrap_or_else(|| panic!("structural query did not route: {query}"));
    search_symbol_graph(store, &kind, &symbol, 25, 0)
        .unwrap()
        .into_iter()
        .map(|r| (r.path, r.snippet))
        .collect()
}

#[test]
fn who_implements_returns_implementors_not_same_named_functions() {
    let (_temp, store) = indexed_store();

    let hits = run("who implements Drawable", &store);
    assert_eq!(hits.len(), 1, "expected only the impl row, got {hits:?}");
    assert_eq!(
        hits[0].1, "Circle implements Drawable at lines 5-7",
        "implementors come from `impl Trait for Type` rows"
    );

    // The lowercase helper `fn drawable()` shares the name with the trait;
    // it must not answer as an implementor.
    let lower = run("who implements drawable", &store);
    assert!(
        lower.is_empty(),
        "fn drawable is not an implementor: {lower:?}"
    );
}

#[test]
fn qualified_impl_queries_resolve_by_trailing_segment() {
    let (_temp, store) = indexed_store();
    for (query, expected) in [
        (
            "who implements std::fmt::Debug",
            "Circle implements std::fmt::Debug at lines 8-12",
        ),
        (
            "who implements Debug",
            "Circle implements Debug at lines 8-12",
        ),
    ] {
        let hits = run(query, &store);
        assert_eq!(
            hits.len(),
            1,
            "{query}: expected the Circle impl, got {hits:?}"
        );
        assert_eq!(hits[0].1, expected, "{query}: unexpected snippet");
    }
}

#[test]
fn router_preserves_identifier_case_and_path() {
    assert_eq!(
        detect_structural_query("who implements Tool"),
        Some(("implements".into(), "Tool".into())),
        "question words fold, identifiers do not"
    );
    assert_eq!(
        detect_structural_query("WHERE IS Config defined"),
        Some(("defined_in".into(), "Config".into())),
        "an upper-case question still routes, the identifier keeps case"
    );
    assert_eq!(
        detect_structural_query("who calls BashTool::execute"),
        Some(("calls".into(), "BashTool::execute".into())),
        "qualified paths survive the router"
    );
}

#[test]
fn rendered_structural_lines_are_one_based() {
    let (_temp, store) = indexed_store();

    // defined_in: struct Circle sits on tree-sitter row 3 → line 4.
    let defs = run("where is Circle defined", &store);
    assert_eq!(defs.len(), 1);
    assert!(
        defs[0].1.contains("defined at lines 4-4"),
        "expected one-based lines 4-4, got {}",
        defs[0].1
    );

    // calls: the `drawable()` call is on tree-sitter row 1 → line 2.
    let callers = run("who calls drawable", &store);
    assert_eq!(callers.len(), 1, "expected the render caller: {callers:?}");
    assert!(
        callers[0].1.contains("at line 2"),
        "expected one-based line 2, got {}",
        callers[0].1
    );

    // called_by: same edge, same rendered line.
    let callees = run("what does render call", &store);
    assert_eq!(
        callees.len(),
        1,
        "expected the drawable callee: {callees:?}"
    );
    assert!(
        callees[0].1.contains("at line 2"),
        "expected one-based line 2, got {}",
        callees[0].1
    );

    // impact: the transitive chain renders the same one-based line.
    let impact = run("impact of drawable", &store);
    assert_eq!(impact.len(), 1, "expected the depth-1 caller: {impact:?}");
    assert!(
        impact[0].1.contains("at line 2 (depth 1)"),
        "expected one-based line 2, got {}",
        impact[0].1
    );
}
