//! The share facts one crab hands another: the address to reach it, the
//! pairing link that carries a code, and the names both sides agree on.
//!
//! Split out of the desktop's card (#3450) so the terminal's `/cowork`
//! picker mints invites that are byte-for-byte the same artifact the card
//! shows. One place owns the format; [`pair_link`] is the link the desktop
//! pair dialog pastes and the QR carries, and the desktop's parser is its
//! inverse.

use crate::config::A2aConfig;

/// The address to hand out, and the reason it may be useless.
///
/// `advertise_url` wins because it is the owner's explicit answer to "how do I
/// reach this box". Without it the bind decides: a loopback gateway cannot be
/// reached from anywhere else, and saying "here is a code" while the listener
/// is bound to 127.0.0.1 is how an hour disappears into a pairing that could
/// never have worked.
pub fn share_target(a2a: &A2aConfig) -> (String, Option<String>) {
    share_target_on(a2a, &HostAddrs::detect())
}

/// The addresses this machine can be reached at from another one. The
/// tailnet address comes first wherever both exist: it does not change when
/// the machine moves network, and a gateway bound to it is seen only by the
/// owner's own machines.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HostAddrs {
    pub tailnet: Option<String>,
    pub lan: Option<String>,
}

impl HostAddrs {
    pub fn detect() -> Self {
        Self {
            tailnet: crate::remote::routes::tailnet_ipv4(
                &crate::remote::routes::collect_interfaces(),
            )
            .map(|ip| ip.to_string()),
            lan: lan_ip(),
        }
    }

    /// The address to suggest to the owner, tailnet first.
    pub fn preferred(&self) -> Option<&str> {
        self.tailnet.as_deref().or(self.lan.as_deref())
    }
}

/// [`share_target`] over a known set of addresses, so the precedence is
/// testable without a real machine's route table.
pub fn share_target_on(a2a: &A2aConfig, addrs: &HostAddrs) -> (String, Option<String>) {
    if !a2a.enabled {
        return (
            format!("http://127.0.0.1:{}", a2a.port),
            Some(
                "the A2A gateway is off on this machine: set [a2a] enabled = true and open the desktop app again."
                    .to_string(),
            ),
        );
    }
    if let Some(url) = a2a
        .advertise_url
        .as_deref()
        .map(str::trim)
        .filter(|u| !u.is_empty())
    {
        return (url.trim_end_matches('/').to_string(), None);
    }
    if is_loopback_bind(&a2a.bind) {
        return (
            format!("http://127.0.0.1:{}", a2a.port),
            Some(match addrs.tailnet.as_deref() {
                Some(ip) => format!(
                    "this machine only accepts local connections, so another crab cannot reach it. To open it only to your machines on the tailnet: [a2a] bind = \"{ip}\" and advertise_url = \"http://{ip}:{}\" (with api_key), then close and reopen the desktop app.",
                    a2a.port
                ),
                None => format!(
                    "this machine only accepts local connections, so another crab cannot reach it. To open it to the network: [a2a] bind = \"0.0.0.0\" and advertise_url = \"http://{}:{}\", then close and reopen the desktop app.",
                    addrs.lan.as_deref().unwrap_or("this-machines-ip"),
                    a2a.port
                ),
            }),
        );
    }
    // A gateway bound to one concrete address is reachable only there; an
    // unspecified bind listens everywhere, so the steadier address wins.
    let host = match a2a.bind.trim().parse::<std::net::IpAddr>() {
        Ok(ip) if !ip.is_unspecified() => ip.to_string(),
        _ => addrs.preferred().unwrap_or("0.0.0.0").to_string(),
    };
    let no_key = a2a
        .api_key
        .as_deref()
        .map(str::trim)
        .unwrap_or("")
        .is_empty();
    let warning = no_key.then(|| {
        "without api_key, any crab on your network can call /a2a/v1. set one in [a2a] api_key."
            .to_string()
    });
    (format!("http://{host}:{}", a2a.port), warning)
}

/// Whether `bind` only answers this machine.
pub fn is_loopback_bind(bind: &str) -> bool {
    matches!(bind.trim(), "127.0.0.1" | "localhost" | "::1")
}

/// This machine's address on the LAN.
///
/// A UDP socket that never sends a packet: `connect` only picks the route, and
/// the local address it reports is the interface the kernel would use. Reading
/// it this way needs no crate and no DNS.
fn lan_ip() -> Option<String> {
    let socket = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
    socket.connect("8.8.8.8:80").ok()?;
    Some(socket.local_addr().ok()?.ip().to_string())
}

/// What this crab calls itself in a pairing link, so the other side's strip
/// shows a name rather than a URL.
pub fn this_host_label() -> String {
    std::env::var("HOSTNAME")
        .ok()
        .map(|h| h.trim().to_string())
        .filter(|h| !h.is_empty())
        .or_else(|| {
            std::fs::read_to_string("/etc/hostname")
                .ok()
                .map(|h| h.trim().to_string())
                .filter(|h| !h.is_empty())
        })
        .unwrap_or_else(|| "this crab".to_string())
}

/// Percent-encode everything outside the unreserved set. A URL carries `:`,
/// `/` and `.`, a code is base32, and a label is whatever the owner typed:
/// every byte outside `A-Z a-z 0-9 - _ . ~` goes out as `%XX` so the link
/// survives being pasted anywhere.
pub fn percent_encode(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.as_bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(*byte as char)
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

/// Build the `opencrabs://pair?…` link the card hands out and the QR carries.
///
/// One function so the link the card shows and the link the parser accepts
/// cannot drift: the desktop's `parse_pair_link` is its inverse, and a test
/// walks the round trip there.
pub fn pair_link(url: &str, code: &str, label: &str) -> String {
    format!(
        "opencrabs://pair?url={}&code={}&label={}",
        percent_encode(url),
        percent_encode(code),
        percent_encode(label),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percent_encode_keeps_the_unreserved_set_and_escapes_the_rest() {
        assert_eq!(percent_encode("http://a.b:1/x"), "http%3A%2F%2Fa.b%3A1%2Fx");
        assert_eq!(percent_encode("OCWUO-2JXVL"), "OCWUO-2JXVL");
        assert_eq!(percent_encode("este pc"), "este%20pc");
    }

    #[test]
    fn the_pair_link_format_is_the_one_the_desktop_parses() {
        let link = pair_link("http://100.64.0.1:18790", "OCWUO-2JXVL", "este pc");
        assert!(link.starts_with("opencrabs://pair?url="), "{link}");
        assert!(link.contains("&code=OCWUO-2JXVL"), "{link}");
        assert!(link.ends_with("&label=este%20pc"), "{link}");
    }

    #[test]
    fn preferred_is_tailnet_first_lan_second() {
        let both = HostAddrs {
            tailnet: Some("100.64.0.1".to_string()),
            lan: Some("192.168.1.5".to_string()),
        };
        assert_eq!(both.preferred(), Some("100.64.0.1"));
        let lan_only = HostAddrs {
            tailnet: None,
            lan: Some("192.168.1.5".to_string()),
        };
        assert_eq!(lan_only.preferred(), Some("192.168.1.5"));
    }

    #[test]
    fn a_loopback_bind_warns_instead_of_handing_out_a_dead_address() {
        let a2a = A2aConfig {
            enabled: true,
            bind: "127.0.0.1".to_string(),
            port: 18790,
            ..Default::default()
        };
        let addrs = HostAddrs {
            tailnet: Some("100.64.0.1".to_string()),
            lan: None,
        };
        let (url, warning) = share_target_on(&a2a, &addrs);
        assert_eq!(url, "http://127.0.0.1:18790");
        let warning = warning.expect("loopback needs the warning");
        assert!(warning.contains("advertise_url"), "{warning}");
        assert!(warning.contains("100.64.0.1"), "{warning}");
    }

    #[test]
    fn an_advertise_url_wins_over_every_derived_address() {
        let a2a = A2aConfig {
            enabled: true,
            bind: "127.0.0.1".to_string(),
            port: 18790,
            advertise_url: Some("http://100.64.0.9:18790".to_string()),
            ..Default::default()
        };
        let (url, warning) = share_target(&a2a);
        assert_eq!(url, "http://100.64.0.9:18790");
        assert!(warning.is_none());
    }
}
