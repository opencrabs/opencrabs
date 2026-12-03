use crate::remote::routes::*;

fn iface(name: &str, ip: &str) -> Iface {
    Iface {
        name: name.to_string(),
        ipv4: ip.parse().unwrap(),
    }
}

#[test]
fn lan_routes_come_from_rfc1918_on_physical_nics() {
    let ifaces = vec![
        iface("en0", "192.168.1.5"),
        iface("en1", "10.0.0.9"),
        iface("eth0", "172.16.4.2"),
        iface("wlan0", "192.168.0.7"),
    ];
    let routes = select_advertised_routes(&ifaces, 18991, None);
    assert_eq!(routes.len(), 4);
    assert!(routes.iter().all(|r| r.kind == RouteKind::Lan));
    assert!(routes.iter().any(|r| r.url == "http://192.168.1.5:18991"));
    assert!(routes.iter().any(|r| r.url == "http://172.16.4.2:18991"));
}

#[test]
fn non_rfc1918_public_and_link_local_are_skipped() {
    let ifaces = vec![
        iface("en0", "93.184.216.34"), // public
        iface("en1", "169.254.3.2"),   // link-local
        iface("en2", "172.32.0.1"),    // just outside 172.16/12
    ];
    assert!(select_advertised_routes(&ifaces, 1, None).is_empty());
}

#[test]
fn bridge_docker_vm_interfaces_are_not_lan() {
    let ifaces = vec![
        iface("bridge0", "192.168.5.5"),
        iface("br-0123abcd", "172.17.0.1"),
        iface("docker0", "172.18.0.1"),
        iface("vmnet8", "192.168.137.1"),
    ];
    assert!(select_advertised_routes(&ifaces, 1, None).is_empty());
}

#[test]
fn tailnet_routes_need_utun_and_cgnat_together() {
    let ifaces = vec![
        iface("utun4", "100.106.89.86"), // tailscale ✓
        iface("utun2", "10.0.0.3"),      // utun but not CGNAT → skipped
        iface("en5", "100.64.1.1"), // CGNAT but physical name → lan? no: 100.64 is not RFC1918 → skipped entirely
    ];
    let routes = select_advertised_routes(&ifaces, 18991, None);
    assert_eq!(routes.len(), 1);
    assert_eq!(routes[0].kind, RouteKind::Tailnet);
    assert_eq!(routes[0].url, "http://100.106.89.86:18991");
}

#[test]
fn tunnel_url_is_announced_and_deduped() {
    let routes = select_advertised_routes(
        &[iface("en0", "192.168.1.5")],
        1,
        Some("https://some-words.trycloudflare.com/"),
    );
    assert_eq!(routes.len(), 2);
    assert_eq!(routes[1].kind, RouteKind::Tunnel);
    assert_eq!(routes[1].url, "https://some-words.trycloudflare.com");
    // same URL twice → once
    let r2 = select_advertised_routes(&[], 1, Some("https://x.trycloudflare.com"));
    assert_eq!(r2.len(), 1);
}

#[test]
fn ordering_is_local_first() {
    let routes = select_advertised_routes(
        &[iface("utun4", "100.64.0.1"), iface("en0", "192.168.1.2")],
        7,
        Some("https://t.trycloudflare.com"),
    );
    let kinds: Vec<_> = routes.iter().map(|r| r.kind).collect();
    assert_eq!(
        kinds,
        vec![RouteKind::Lan, RouteKind::Tailnet, RouteKind::Tunnel]
    );
}

#[test]
fn host_id_is_created_once_and_stable() {
    let dir = tempfile::tempdir().unwrap();
    let a = host_id(dir.path()).unwrap();
    let b = host_id(dir.path()).unwrap();
    assert_eq!(a, b, "host_id must be stable across calls");
    assert!(a.starts_with("h-") && a.len() > 10);
}

#[test]
fn collect_interfaces_smoke() {
    // Real-machine smoke: must not panic; loopback must never appear.
    let ifaces = collect_interfaces();
    assert!(ifaces.iter().all(|i| !i.name.starts_with("lo")));
    assert!(ifaces.iter().all(|i| !i.ipv4.is_loopback()));
}

// ── #3251: the direct addresses a pairing names ─────────────────────────────

#[test]
fn the_tailnet_address_is_the_one_a_tailnet_route_would_announce() {
    // The share card suggests this address; it has to be the same pair the
    // route announcement accepts, or the card names a door nobody announces.
    let table = vec![
        iface("docker0", "100.70.0.1"),
        iface("eth0", "192.168.1.20"),
        iface("tailscale0", "100.98.134.73"),
    ];
    assert_eq!(tailnet_ipv4(&table), Some("100.98.134.73".parse().unwrap()));
    let tailnet: Vec<_> = select_advertised_routes(&table, 1, None)
        .into_iter()
        .filter(|r| r.kind == RouteKind::Tailnet)
        .map(|r| r.url)
        .collect();
    assert_eq!(tailnet, vec!["http://100.98.134.73:1".to_string()]);

    // A CGNAT address on a non-tailnet interface is not a tailnet.
    assert_eq!(tailnet_ipv4(&table[..2]), None);
}

#[test]
fn announced_routes_follow_the_bind_address() {
    let machine = vec![
        iface("eth0", "192.168.1.185"),
        iface("tailscale0", "100.118.255.80"),
    ];
    let urls = |bind: &str| -> Vec<String> {
        select_advertised_routes(&reachable_through_bind(&machine, bind), 9, None)
            .into_iter()
            .map(|r| r.url)
            .collect()
    };
    // A loopback gateway answers nobody else: nothing to announce.
    assert!(urls("127.0.0.1").is_empty());
    assert!(urls("::1").is_empty());
    // A gateway bound to one address is reachable there and nowhere else.
    assert_eq!(urls("100.118.255.80"), vec!["http://100.118.255.80:9"]);
    assert_eq!(urls("192.168.1.185"), vec!["http://192.168.1.185:9"]);
    // Unspecified listens everywhere.
    assert_eq!(urls("0.0.0.0").len(), 2);
    assert_eq!(urls("").len(), 2);
    // A hostname cannot be resolved here: unfiltered, as before the filter.
    assert_eq!(urls("buildbox").len(), 2);
}

#[test]
fn direct_routes_name_the_tailnet_before_the_lan_and_never_a_tunnel() {
    let machine = vec![
        iface("eth0", "192.168.1.185"),
        iface("tailscale0", "100.118.255.80"),
    ];
    let direct = direct_routes(&machine, "0.0.0.0", 18790);
    let kinds: Vec<_> = direct.iter().map(|r| r.kind).collect();
    assert_eq!(kinds, vec![RouteKind::Tailnet, RouteKind::Lan]);
    assert_eq!(direct[0].url, "http://100.118.255.80:18790");
    // Loopback: no direct address at all, so the caller falls to the tunnel.
    assert!(direct_routes(&machine, "127.0.0.1", 18790).is_empty());
    // A concrete LAN bind: the tailnet does not answer for it.
    let lan: Vec<_> = direct_routes(&machine, "192.168.1.185", 18790)
        .into_iter()
        .map(|r| r.kind)
        .collect();
    assert_eq!(lan, vec![RouteKind::Lan]);
}
