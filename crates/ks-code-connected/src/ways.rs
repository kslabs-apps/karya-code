//! Address rules, peer address lists and connection racing (`specs/connected-computers.md`, page 75).
//! Free of Karya: knows no ledger and no window.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, UdpSocket};
use std::time::Duration;

/// Most addresses kept for one paired computer.
pub const MOST_ADDRESSES: usize = 8;
/// Delay before trying the next address alongside an earlier attempt that has not finished or failed yet.
pub const RACE_DELAY: Duration = Duration::from_millis(500);
/// Lowest port a paired computer may announce.
pub const MIN_PORT: u16 = 1024;
/// MagicDNS service IP probed without sending packets to learn this computer's Tailscale IPv4 address.
const TAILSCALE_PROBE_V4: Ipv4Addr = Ipv4Addr::new(100, 100, 100, 100);
/// Tailscale ULA prefix probed without sending packets to learn this computer's Tailscale IPv6 address.
const TAILSCALE_PROBE_V6: Ipv6Addr = Ipv6Addr::new(0xfd7a, 0x115c, 0xa1e0, 0, 0, 0, 0, 1);

/// Why an IP address is accepted or refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AddressRule {
    Allowed,
    /// A Tailscale address (`100.64.0.0/10` or `fd7a:115c:a1e0::/48`) while the switch is off or this
    /// computer has no Tailscale address itself.
    TailscaleOff,
    /// Outside private, link-local, loopback and (when allowed) Tailscale ranges.
    NotPrivate,
}

/// True for Tailscale addresses in both IPv4 `100.64.0.0/10` and IPv6 `fd7a:115c:a1e0::/48`.
/// IPv4-mapped IPv6 addresses (`::ffff:100.64.0.1`) are canonicalized to IPv4 first.
pub fn is_tailscale(address: IpAddr) -> bool {
    match address.to_canonical() {
        IpAddr::V4(a) => {
            let [o0, o1, ..] = a.octets();
            o0 == 100 && (o1 & 0xc0) == 64
        }
        IpAddr::V6(a) => {
            let [s0, s1, s2, ..] = a.segments();
            s0 == 0xfd7a && s1 == 0x115c && s2 == 0xa1e0
        }
    }
}

/// True for ordinary private, link-local and loopback addresses, excluding Tailscale's IPv4 and IPv6 ranges.
/// Home-LAN IPv6 ULAs (`fc00::/7` outside `fd7a:115c:a1e0::/48`) stay allowed.
pub fn is_private_non_tailscale(address: IpAddr) -> bool {
    if is_tailscale(address) {
        return false;
    }
    match address.to_canonical() {
        IpAddr::V4(a) => a.is_private() || a.is_link_local() || a.is_loopback(),
        IpAddr::V6(a) => a.is_loopback() || a.is_unique_local() || a.is_unicast_link_local(),
    }
}

/// Applies the owner's single Tailscale switch rule covering both `100.64.0.0/10` and `fd7a:115c:a1e0::/48`.
/// When the switch is on, a Tailscale address is accepted only if this computer has a Tailscale address itself.
pub fn check_ip(address: IpAddr, tailscale_on: bool, local_has_tailscale: bool) -> AddressRule {
    if is_tailscale(address) {
        if tailscale_on && local_has_tailscale { AddressRule::Allowed } else { AddressRule::TailscaleOff }
    } else if is_private_non_tailscale(address) {
        AddressRule::Allowed
    } else {
        AddressRule::NotPrivate
    }
}

pub fn is_allowed(address: IpAddr, tailscale_on: bool, local_has_tailscale: bool) -> bool {
    check_ip(address, tailscale_on, local_has_tailscale) == AddressRule::Allowed
}

/// Source address the OS would pick when talking to `target`, without sending any packet.
pub fn local_ip_for(target: IpAddr) -> Option<IpAddr> {
    let bind = match target {
        IpAddr::V4(_) => SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), 0),
        IpAddr::V6(_) => SocketAddr::new(IpAddr::V6(Ipv6Addr::UNSPECIFIED), 0),
    };
    let socket = UdpSocket::bind(bind).ok()?;
    socket.connect(SocketAddr::new(target, 9)).ok()?;
    socket.local_addr().ok().map(|a| a.ip().to_canonical())
}

/// True when the OS route source toward `target` is itself a Tailscale address.
/// Strictly checks the route to `target` (never falls back to another interface's Tailscale address).
/// Note: if this computer itself holds an ISP CGNAT `100.64.0.0/10` address (some mobile/fibre links),
/// that address IS treated as Tailscale; this is harmless because the switch is off by default and the
/// pinned Ed25519 TLS 1.3 key stays mandatory.
pub fn local_has_tailscale_for(target: IpAddr) -> bool {
    route_allows_tailscale(target, local_ip_for(target.to_canonical()))
}

/// Pure check: for a Tailscale target, the route/socket local address for *that* connection must be Tailscale.
pub fn route_allows_tailscale(target: IpAddr, local_source: Option<IpAddr>) -> bool {
    !is_tailscale(target) || local_source.is_some_and(is_tailscale)
}

/// This computer's own Tailscale address, if the OS routes Tailscale ranges from a Tailscale address.
/// Sends no packets.
pub fn own_tailscale_ip() -> Option<IpAddr> {
    for probe in [IpAddr::V4(TAILSCALE_PROBE_V4), IpAddr::V6(TAILSCALE_PROBE_V6)] {
        if let Some(ip) = local_ip_for(probe).filter(|ip| is_tailscale(*ip)) {
            return Some(ip);
        }
    }
    None
}

/// Whether `label` is a valid single DNS/mDNS label (ASCII letters, digits, hyphen; no dots).
fn is_single_label(label: &str) -> bool {
    (1..=63).contains(&label.len())
        && !label.starts_with('-')
        && !label.ends_with('-')
        && label.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

/// Normalizes an own host name (`My-Mac` or `My-Mac.local`) to lowercase `my-mac.local`.
pub fn clean_own_name(raw: &str) -> Option<String> {
    let trimmed = raw.trim().trim_end_matches('.');
    let lower = trimmed.to_ascii_lowercase();
    let label = lower.strip_suffix(".local").unwrap_or(&lower);
    is_single_label(label).then(|| format!("{label}.local"))
}

/// Whether `host` is strictly `<one-label>.local` (no subdomains, no traversal, ASCII label only).
pub fn is_one_label_local(host: &str) -> bool {
    let trimmed = host.trim_end_matches('.');
    let Some((label, suffix)) = trimmed.rsplit_once('.') else { return false };
    suffix.eq_ignore_ascii_case("local") && is_single_label(label)
}

/// Validates an address announced by a paired computer in its greeting.
/// Allows only:
/// - an IP address permitted by the current rule (and no loopback unless the connection itself is loopback), or
/// - `<one-label>.local`;
///
/// always with port >= 1024.
pub fn clean_peer_address(raw: &str, peer_is_loopback: bool, tailscale_on: bool) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 128 {
        return None;
    }
    if let Ok(addr) = trimmed.parse::<SocketAddr>() {
        if addr.port() < MIN_PORT {
            return None;
        }
        let ip = addr.ip().to_canonical();
        if ip.is_loopback() && !peer_is_loopback {
            return None;
        }
        // Only check format/switch here; each connection re-checks local Tailscale address after connecting.
        if !is_allowed(ip, tailscale_on, tailscale_on) {
            return None;
        }
        return Some(SocketAddr::new(ip, addr.port()).to_string());
    }
    let (host, port_str) = trimmed.rsplit_once(':')?;
    if host.contains(':') {
        return None;
    }
    let port: u16 = port_str.parse().ok()?;
    if port < MIN_PORT {
        return None;
    }
    if !is_one_label_local(host) {
        return None;
    }
    Some(format!("{}:{port}", host.trim_end_matches('.').to_ascii_lowercase()))
}

/// Builds the ordered list of addresses to try for a computer (at most [`MOST_ADDRESSES`]):
/// last good first, then announced addresses, then the typed address.
/// Always keeps the last good and typed addresses when deduplicating and truncating.
pub fn merge_addresses(last_good: Option<&str>, announced: &[String], typed: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let push_unique = |list: &mut Vec<String>, item: &str| {
        let item = item.trim();
        if !item.is_empty() && !list.iter().any(|existing| existing.eq_ignore_ascii_case(item)) {
            list.push(item.to_owned());
        }
    };
    if let Some(good) = last_good {
        push_unique(&mut out, good);
    }
    for addr in announced {
        push_unique(&mut out, addr);
    }
    let typed = typed.trim();
    if !typed.is_empty() && !out.iter().any(|existing| existing.eq_ignore_ascii_case(typed)) {
        if out.len() >= MOST_ADDRESSES {
            out.truncate(MOST_ADDRESSES - 1);
        }
        out.push(typed.to_owned());
    }
    out.truncate(MOST_ADDRESSES);
    out
}

/// Updates an existing list with a newly discovered good address, moving it to the front.
pub fn remember_good(existing: &[String], good: &str, typed: &str) -> Vec<String> {
    merge_addresses(Some(good), existing, typed)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(s: &str) -> IpAddr {
        s.parse().unwrap()
    }

    #[test]
    fn tailscale_ranges_and_boundaries_cover_ipv4_ipv6_and_mapped() {
        // IPv4 100.64.0.0/10 boundaries and neighbors.
        for addr in ["100.64.0.0", "100.64.0.1", "100.100.100.100", "100.127.255.255", "::ffff:100.64.0.1", "::ffff:100.127.255.255"] {
            assert!(is_tailscale(ip(addr)), "{addr} must be Tailscale");
            assert!(!is_private_non_tailscale(ip(addr)), "{addr}");
            assert_eq!(check_ip(ip(addr), false, false), AddressRule::TailscaleOff, "{addr} off");
            assert_eq!(check_ip(ip(addr), false, true), AddressRule::TailscaleOff, "{addr} off with local ts");
            assert_eq!(check_ip(ip(addr), true, false), AddressRule::TailscaleOff, "{addr} on without local ts");
            assert_eq!(check_ip(ip(addr), true, true), AddressRule::Allowed, "{addr} on with local ts");
        }
        for addr in ["100.63.255.255", "100.128.0.0", "::ffff:100.63.255.255", "::ffff:100.128.0.0"] {
            assert!(!is_tailscale(ip(addr)), "{addr} must not be Tailscale");
            assert_eq!(check_ip(ip(addr), false, false), AddressRule::NotPrivate, "{addr}");
            assert_eq!(check_ip(ip(addr), true, true), AddressRule::NotPrivate, "{addr}");
        }

        // IPv6 fd7a:115c:a1e0::/48 boundaries.
        for addr in ["fd7a:115c:a1e0::", "fd7a:115c:a1e0::1", "fd7a:115c:a1e0:ffff:ffff:ffff:ffff:ffff"] {
            assert!(is_tailscale(ip(addr)), "{addr} must be Tailscale");
            assert!(!is_private_non_tailscale(ip(addr)), "{addr}");
            assert_eq!(check_ip(ip(addr), false, false), AddressRule::TailscaleOff, "{addr} off");
            assert_eq!(check_ip(ip(addr), true, false), AddressRule::TailscaleOff, "{addr} on without local ts");
            assert_eq!(check_ip(ip(addr), true, true), AddressRule::Allowed, "{addr} on with local ts");
        }

        // Ordinary home-LAN IPv6 ULAs right beside Tailscale's /48 stay allowed even with switch off.
        for addr in ["fd00::1", "fc00::1", "fd7a:115c:a1df:ffff:ffff:ffff:ffff:ffff", "fd7a:115c:a1e1::", "fe80::1", "::1"] {
            assert!(!is_tailscale(ip(addr)), "{addr} is home IPv6");
            assert_eq!(check_ip(ip(addr), false, false), AddressRule::Allowed, "{addr} stays allowed");
            assert_eq!(check_ip(ip(addr), true, false), AddressRule::Allowed, "{addr} stays allowed");
        }
    }

    #[test]
    fn peer_announced_addresses_are_strictly_filtered() {
        assert_eq!(clean_peer_address("192.168.1.5:47531", false, false).as_deref(), Some("192.168.1.5:47531"));
        assert_eq!(clean_peer_address("My-Mac.LOCAL:47531", false, false).as_deref(), Some("my-mac.local:47531"));
        assert_eq!(clean_peer_address("[fd00::1]:47531", false, false).as_deref(), Some("[fd00::1]:47531"));
        assert_eq!(clean_peer_address("127.0.0.1:47531", false, false), None, "loopback rejected on non-loopback link");
        assert_eq!(clean_peer_address("127.0.0.1:47531", true, false).as_deref(), Some("127.0.0.1:47531"));
        assert_eq!(clean_peer_address("192.168.1.5:80", false, false), None, "port < 1024 rejected");
        assert_eq!(clean_peer_address("8.8.8.8:47531", false, true), None, "public IP rejected");
        assert_eq!(clean_peer_address("a.b.local:47531", false, false), None, "multi-label .local rejected");
        assert_eq!(clean_peer_address("evil.example:47531", false, false), None, "non-.local rejected");
        assert_eq!(clean_peer_address("-bad.local:47531", false, false), None);
        assert_eq!(clean_peer_address("100.64.0.2:47531", false, false), None, "tailscale off");
        assert_eq!(clean_peer_address("100.64.0.2:47531", false, true).as_deref(), Some("100.64.0.2:47531"));
        assert_eq!(clean_peer_address("[fd7a:115c:a1e0::2]:47531", false, false), None, "tailscale v6 off");
        assert_eq!(clean_peer_address("[fd7a:115c:a1e0::2]:47531", false, true).as_deref(), Some("[fd7a:115c:a1e0::2]:47531"));
        assert_eq!(clean_peer_address("[::ffff:100.64.0.2]:47531", false, false), None);
        assert_eq!(clean_peer_address("[::ffff:100.64.0.2]:47531", false, true).as_deref(), Some("100.64.0.2:47531"));
        assert_eq!(clean_own_name("Sumits-Mac"), Some("sumits-mac.local".into()));
        assert_eq!(clean_own_name("Sumits-Mac.local."), Some("sumits-mac.local".into()));
        assert_eq!(clean_own_name("a.b"), None);
    }

    #[test]
    fn non_tailscale_route_source_is_refused_for_cgnat_target() {
        let ts_v4 = ip("100.64.0.2");
        let ts_v6 = ip("fd7a:115c:a1e0::2");
        let home_v6 = ip("fd00::2");
        // ISP CGNAT target routed via WAN/LAN source must be refused even when Tailscale exists on another interface.
        assert!(!route_allows_tailscale(ts_v4, Some(ip("192.168.1.10"))));
        assert!(!route_allows_tailscale(ts_v4, Some(ip("203.0.113.5"))));
        assert!(!route_allows_tailscale(ts_v4, None));
        assert!(route_allows_tailscale(ts_v4, Some(ip("100.64.0.1"))));
        assert!(!route_allows_tailscale(ts_v6, Some(ip("fd00::1"))));
        assert!(route_allows_tailscale(ts_v6, Some(ip("fd7a:115c:a1e0::1"))));
        // Non-Tailscale home IPv6 target does not require a Tailscale local source.
        assert!(route_allows_tailscale(home_v6, Some(ip("fd00::1"))));
    }

    #[test]
    fn address_list_keeps_order_deduplicates_and_caps_at_eight() {
        let announced: Vec<String> = (1..=10).map(|i| format!("192.168.1.{i}:47531")).collect();
        let list = merge_addresses(Some("192.168.1.9:47531"), &announced, "mac.local:47531");
        assert_eq!(list.len(), MOST_ADDRESSES);
        assert_eq!(list[0], "192.168.1.9:47531");
        assert_eq!(list[MOST_ADDRESSES - 1], "mac.local:47531");
        assert_eq!(list.iter().filter(|a| *a == "192.168.1.9:47531").count(), 1);
    }
}
