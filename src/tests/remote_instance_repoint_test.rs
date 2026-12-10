//! A paired crab that moved keeps its pairing only at an address where the
//! same crab answers (#3250).
//!
//! The new address is checked with the crab's own credential against
//! `/a2a/routes`, and the announced host id has to be the one the pairing was
//! stored under. Anything else would hand one crab's name and token to
//! whatever answers at the pasted URL.

use crate::remote::instance_store::{KnownInstance, repoint, repointed};

fn known() -> KnownInstance {
    KnownInstance {
        host_id: "host-a".to_string(),
        label: "servidor".to_string(),
        url: "http://10.0.0.2:18790".to_string(),
        token: "ocpair_token".to_string(),
        added_at: 1,
        last_ok: 2,
        glyph: Some("S".to_string()),
        scopes: Some(vec!["a2a:read".to_string(), "a2a:manage".to_string()]),
    }
}

#[test]
fn the_same_crab_at_a_new_address_moves_and_keeps_everything_else() {
    let moved = repointed(&known(), " https://crab.example.com/ ", "host-a").expect("same crab");
    assert_eq!(moved.url, "https://crab.example.com");
    let KnownInstance {
        host_id,
        label,
        url: _,
        token,
        added_at,
        last_ok,
        glyph,
        scopes,
    } = moved;
    let before = known();
    assert_eq!(host_id, before.host_id);
    assert_eq!(label, before.label);
    assert_eq!(token, before.token, "the credential travels with the crab");
    assert_eq!(added_at, before.added_at);
    assert_eq!(last_ok, before.last_ok);
    assert_eq!(glyph, before.glyph);
    assert_eq!(scopes, before.scopes, "the grant travels with the crab");
}

#[test]
fn another_crab_at_the_address_is_refused() {
    let err = repointed(&known(), "https://crab.example.com", "host-b")
        .expect_err("a different host id is a different crab");
    assert!(format!("{err:#}").contains("host-b"), "{err:#}");
}

/// A crab paired without an announcement is keyed by the URL it was paired
/// at, and no new address can announce that id: it is moved by pairing again,
/// never by a check that cannot tell it apart.
#[test]
fn a_crab_keyed_by_its_old_url_cannot_be_moved() {
    let mut derived = known();
    derived.host_id = "url:10.0.0.2:18790".to_string();
    assert!(repointed(&derived, "https://crab.example.com", "url:10.0.0.2:18790").is_err());
}

#[test]
fn an_empty_address_is_refused() {
    assert!(repointed(&known(), "   ", "host-a").is_err());
}

/// Nothing listens on this port, so the check fails before any id is read and
/// the stored crab is not touched.
#[tokio::test]
async fn an_address_that_does_not_answer_is_refused() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    let addr = listener.local_addr().expect("addr");
    drop(listener);
    let result = repoint(&known(), &format!("http://{addr}")).await;
    assert!(result.is_err(), "a dead address is not the crab");
}
