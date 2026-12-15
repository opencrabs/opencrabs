//! Tests for where the sharing card sends the other crab.
//!
//! Kept apart from `instances_wiring_test` because the rule under test is not
//! the card's shape: it is which address wins when the machine publishes more
//! than one, and that rule was wrong in a way only a real machine showed.

use crate::dashboard_instances::share_address;
use opencrabs::config::A2aConfig;
use opencrabs::remote::tunnel::TunnelState;

fn loopback() -> A2aConfig {
    A2aConfig {
        enabled: true,
        bind: "127.0.0.1".to_string(),
        port: 18790,
        ..Default::default()
    }
}

fn live(url: &str) -> TunnelState {
    TunnelState {
        pid: 4242,
        url: url.to_string(),
        port: 18790,
        origin_host: "127.0.0.1".to_string(),
        binary: "/tmp/cloudflared".to_string(),
        started_at: 1_700_000_000,
    }
}

#[test]
fn a_running_tunnel_beats_the_bind_address() {
    // Measured on the lenovo, 21 Nov: cloudflared was publishing 18790 on a
    // public hostname while the card insisted the machine was local-only and
    // handed out 127.0.0.1. A tunnel that is up is the only address another
    // crab can dial, so it wins, and the two paragraphs that exist to explain
    // an unreachable address must go with it.
    let tunnel = live("https://x.trycloudflare.com");
    let (url, warning, snippet) = share_address(&loopback(), Some(&tunnel));

    assert_eq!(url, "https://x.trycloudflare.com");
    assert!(
        warning.is_none(),
        "a reachable address may not carry a warning: {warning:?}"
    );
    assert!(
        snippet.is_none(),
        "the TOML block tells the owner to change a bind that no longer matters"
    );
}

#[test]
fn without_a_tunnel_the_bind_address_decides() {
    let (url, warning, snippet) = share_address(&loopback(), None);

    assert_eq!(url, "http://127.0.0.1:18790");
    assert!(
        warning.is_some(),
        "loopback is unreachable from another machine and the card must say so"
    );
    assert!(
        snippet.is_some(),
        "the warning names keys; the block is the thing the owner copies"
    );
}

#[test]
fn an_advertised_address_needs_no_tunnel_and_no_warning() {
    // A machine already published on the LAN (or through tailscale) has nothing
    // left to warn about: the owner said how to reach it, and the bind agrees.
    let a2a = A2aConfig {
        bind: "0.0.0.0".to_string(),
        advertise_url: Some("http://192.168.1.114:18790".to_string()),
        ..loopback()
    };
    let (url, warning, snippet) = share_address(&a2a, None);

    assert_eq!(url, "http://192.168.1.114:18790");
    assert!(warning.is_none(), "the owner already said how to reach it");
    // A block may still be there for an unrelated missing key; what must not be
    // there is a bind instruction for a bind that is already open.
    if let Some(snippet) = snippet {
        assert!(
            !snippet.contains("bind ="),
            "the bind is already 0.0.0.0: {snippet}"
        );
    }
}

#[test]
fn an_advertised_address_over_a_loopback_bind_is_still_a_lie() {
    // The one case that matters on a real machine: `advertise_url` written
    // before `bind` was changed. The card hands the address out, but the
    // listener is still on 127.0.0.1, so the block that fixes it must stay.
    let a2a = A2aConfig {
        advertise_url: Some("http://192.168.1.114:18790".to_string()),
        ..loopback()
    };
    let (url, _warning, snippet) = share_address(&a2a, None);

    assert_eq!(url, "http://192.168.1.114:18790");
    let snippet = snippet.expect("the bind still has to be opened");
    assert!(
        snippet.contains("bind ="),
        "the block is the thing that names the key: {snippet}"
    );
}

// ── #3251: the wide card, the tailnet first, the tunnel behind the key ──────

use crate::dashboard_instances::{
    ShareTunnel, share_card_box, share_config_snippet_on, tunnel_blocked,
};
use opencrabs::remote::share::{HostAddrs, share_target_on};

fn on_tailnet() -> HostAddrs {
    HostAddrs {
        tailnet: Some("100.98.134.73".to_string()),
        lan: Some("192.168.1.20".to_string()),
    }
}

#[test]
fn the_share_card_is_40rem_at_most_and_never_wider_than_the_window() {
    let rem = 16.0;
    // A big window: the card stops at 40rem.
    let (width, height) = share_card_box(rem, 1920.0, 1080.0);
    assert_eq!(width, 40.0 * rem);
    assert_eq!(height, 44.0 * rem);
    // A narrow, short window: the card fits inside it, margin included.
    for (w, h) in [(500.0, 400.0), (300.0, 200.0), (10.0, 10.0)] {
        let (width, height) = share_card_box(rem, w, h);
        assert!(width <= w, "{width} wider than a {w}px window");
        assert!(height <= h, "{height} taller than a {h}px window");
        assert!(width >= 0.0 && height >= 0.0);
    }
}

#[test]
fn a_loopback_gateway_on_a_tailnet_is_told_to_bind_its_100x_address() {
    let (url, warning) = share_target_on(&loopback(), &on_tailnet());
    assert_eq!(url, "http://127.0.0.1:18790");
    let warning = warning.expect("loopback is unreachable");
    assert!(warning.contains("100.98.134.73"), "{warning}");
    assert!(
        !warning.contains("0.0.0.0"),
        "the tailnet, not every interface: {warning}"
    );

    let snippet = share_config_snippet_on(&loopback(), &on_tailnet()).expect("a block");
    assert!(snippet.contains("bind = \"100.98.134.73\""), "{snippet}");
    assert!(
        snippet.contains("advertise_url = \"http://100.98.134.73:18790\""),
        "{snippet}"
    );

    // No tailnet: the LAN, bound on every interface, as before.
    let lan_only = HostAddrs {
        tailnet: None,
        lan: Some("192.168.1.20".to_string()),
    };
    let snippet = share_config_snippet_on(&loopback(), &lan_only).expect("a block");
    assert!(snippet.contains("bind = \"0.0.0.0\""), "{snippet}");
    assert!(snippet.contains("http://192.168.1.20:18790"), "{snippet}");
}

#[test]
fn a_concrete_bind_is_shared_at_that_bind() {
    let a2a = A2aConfig {
        bind: "100.125.20.50".to_string(),
        api_key: Some("k".to_string()),
        ..loopback()
    };
    let (url, warning) = share_target_on(&a2a, &on_tailnet());
    assert_eq!(
        url, "http://100.125.20.50:18790",
        "the bind, not another address"
    );
    assert!(warning.is_none());

    // Every interface: the steadier address, the tailnet's.
    let open = A2aConfig {
        bind: "0.0.0.0".to_string(),
        ..a2a
    };
    let (url, _) = share_target_on(&open, &on_tailnet());
    assert_eq!(url, "http://100.98.134.73:18790");
}

#[test]
fn the_tunnel_button_needs_an_api_key_and_a_live_gateway() {
    let keyless = loopback();
    let why = tunnel_blocked(&keyless).expect("no key, no tunnel");
    assert!(why.contains("api_key"), "{why}");
    let off = A2aConfig {
        enabled: false,
        api_key: Some("k".to_string()),
        ..loopback()
    };
    assert!(tunnel_blocked(&off).is_some());
    let keyed = A2aConfig {
        api_key: Some("uma-chave-longa".to_string()),
        ..loopback()
    };
    assert_eq!(tunnel_blocked(&keyed), None);
    // The card's rule is the tunnel's rule: what one refuses, so does the other.
    for a2a in [&keyless, &off, &keyed] {
        assert_eq!(
            tunnel_blocked(a2a).is_some(),
            opencrabs::remote::tunnel::gateway_gate(a2a).is_err()
        );
    }
}

#[test]
fn a_double_click_opens_one_tunnel() {
    let mut state = ShareTunnel::Idle;
    assert!(state.click());
    assert_eq!(state, ShareTunnel::Starting);
    assert!(
        !state.click(),
        "a second click while starting opens nothing"
    );
    state = ShareTunnel::Up("https://x.trycloudflare.com".to_string());
    assert!(!state.click());
    state = ShareTunnel::Failed("cloudflared download failed".to_string());
    assert!(state.click(), "the retry");
}
