//! `opencrabs connect --scopes` and the scopes a pairing code can mint
//! (#3248, part of #3210).
//!
//! A scope the pairing store accepts but the CLI cannot name is an op nobody
//! can reach over a paired link. A scope that slips into the flag's default
//! is an elevated grant nobody asked for. Both are checked against the real
//! tables, not a copy of them, so adding a scope fails here until the CLI and
//! the default both answer for it.

use crate::cli::connect::parse_scopes;
use crate::cli::{Cli, Commands};
use crate::remote::pairing::PairingStore;
use crate::remote::scopes::{ALL_SCOPES, BASE_SCOPES, ELEVATED_SCOPES, SCOPE_MANAGE, is_elevated};
use clap::Parser;

/// The `--scopes` value `opencrabs connect` runs with when none is typed.
fn default_scopes_arg() -> String {
    let cli = Cli::try_parse_from(["opencrabs", "connect"]).expect("connect parses");
    match cli.command {
        Some(Commands::Connect { scopes, .. }) => scopes,
        other => panic!("expected the connect command, got {other:?}"),
    }
}

#[test]
fn every_mintable_scope_has_a_cli_name() {
    for scope in ALL_SCOPES {
        // The short name is the wire name without its namespace.
        let short = scope.strip_prefix("a2a:").expect("wire scopes are a2a:*");
        assert_eq!(parse_scopes(short).expect(short), vec![scope.to_string()]);
        assert_eq!(parse_scopes(scope).expect(scope), vec![scope.to_string()]);
    }
}

#[test]
fn every_scope_the_cli_names_can_be_minted() {
    let dir = tempfile::tempdir().expect("tempdir");
    let store = PairingStore::new(dir.path().join("pairing.json"));
    let every = parse_scopes("read,send,manage,cowork").expect("all four");
    assert_eq!(every.len(), ALL_SCOPES.len());
    store
        .mint_code(&every)
        .expect("the store accepts what the CLI names");
}

#[test]
fn the_default_never_gains_an_elevated_scope() {
    let default = parse_scopes(&default_scopes_arg()).expect("the default parses");
    for scope in &default {
        assert!(!is_elevated(scope), "default carries elevated {scope}");
    }
    for elevated in ELEVATED_SCOPES {
        assert!(!default.iter().any(|s| s == elevated));
    }
    // And it is still the full base grant: narrowing the default by accident
    // would break every paired client that relies on it.
    let mut base: Vec<String> = BASE_SCOPES.iter().map(|s| s.to_string()).collect();
    let mut got = default.clone();
    base.sort();
    got.sort();
    assert_eq!(got, base);
}

#[test]
fn manage_is_granted_only_when_named() {
    assert_eq!(parse_scopes("manage").expect("manage"), vec![SCOPE_MANAGE]);
    assert_eq!(
        parse_scopes(" A2A:MANAGE ").expect("full name, any case"),
        vec![SCOPE_MANAGE]
    );
    let with = parse_scopes("read,send,manage").expect("explicit");
    assert!(with.iter().any(|s| s == SCOPE_MANAGE));
    let without = parse_scopes("read,send").expect("base");
    assert!(!without.iter().any(|s| s == SCOPE_MANAGE));
}

#[test]
fn an_unknown_scope_names_manage_in_its_hint() {
    let err = parse_scopes("admin").expect_err("admin is not a scope");
    assert!(err.to_string().contains("manage"), "{err}");
}

/// `connect --no-tunnel` exists and is off unless typed: the default still
/// prints the direct addresses first and opens the quick tunnel last (#3251).
#[test]
fn connect_no_tunnel_is_a_flag_that_defaults_off() {
    let parsed = |args: &[&str]| -> bool {
        match Cli::try_parse_from(args).expect("connect parses").command {
            Some(Commands::Connect { no_tunnel, .. }) => no_tunnel,
            other => panic!("expected the connect command, got {other:?}"),
        }
    };
    assert!(!parsed(&["opencrabs", "connect"]));
    assert!(parsed(&["opencrabs", "connect", "--no-tunnel"]));
}

/// The pairing flow names the direct addresses before it starts a tunnel,
/// and every way into the tunnel goes through the shared gate (#3251).
#[test]
fn connect_names_direct_addresses_before_the_tunnel_and_gates_it() {
    let source = include_str!("../cli/connect.rs");
    let (_, flow) = source
        .split_once("// ── main flow")
        .expect("the main flow is marked");
    let gate = flow.find("tunnel::gateway_gate(").expect("the gate runs");
    let direct = flow
        .find("direct_routes(")
        .expect("direct addresses are read");
    let open = flow
        .find("tunnel::open(")
        .expect("the tunnel opens through the shared door");
    assert!(
        gate < direct && direct < open,
        "gate, then direct, then tunnel"
    );
    assert!(
        !flow.contains("tunnel::start("),
        "connect must not bypass tunnel::open"
    );
}
