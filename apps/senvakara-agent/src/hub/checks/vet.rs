//! The SSRF rule of uptime checks (MON-IMPL-42): a check reaches only
//! public addresses unless the user allowed private ones for it.
//!
//! The target is resolved once; every address it resolves to is vetted,
//! and the connection is made to the vetted address itself, so a second
//! lookup cannot swap in another one (DNS rebinding). A name that resolves
//! to any refused address is refused as a whole. Refused without
//! `allow_private`: loopback, private and shared (CGNAT) ranges, link-local
//! (with the cloud metadata address 169.254.169.254), unique-local IPv6,
//! documentation, benchmarking and other special ranges, IPv6 forms that
//! embed such an IPv4 address, and the hub's own addresses. Refused always:
//! the unspecified address, multicast and broadcast.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, ToSocketAddrs, UdpSocket};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

/// Lookups running at once. The std resolver has no timeout, so a lookup
/// that hangs keeps its thread until the system resolver gives up; this
/// bounds how many such threads exist.
const MAX_LOOKUPS: usize = 8;
const LOOKUP_STACK: usize = 64 * 1024;
/// Addresses kept from one lookup.
const MAX_ADDRESSES: usize = 16;

static LOOKUPS: AtomicUsize = AtomicUsize::new(0);

/// Resolves `host` and returns the address to connect to.
///
/// Fails with a sentence for the user when the name does not resolve in
/// time, or when an address is refused by the rule in the module docs.
pub(crate) fn vetted(
    host: &str,
    port: u16,
    allow_private: bool,
    timeout: Duration,
) -> Result<SocketAddr, String> {
    let addresses = resolve(host, port, timeout)?;
    for address in &addresses {
        if let Some(why) = refusal(address.ip(), allow_private) {
            return Err(format!(
                "{host} resolves to {} ({why}); allow private addresses for this \
                 check to reach it",
                address.ip()
            ));
        }
    }
    // IPv4 first when the name has both: a hub on a small server often
    // has no IPv6 route, and Windows lists ::1 first for localhost.
    addresses
        .iter()
        .find(|address| address.is_ipv4())
        .or_else(|| addresses.first())
        .copied()
        .ok_or_else(|| format!("{host} has no address"))
}

/// Why `ip` may not be checked, or `None` when it may.
pub(crate) fn refusal(ip: IpAddr, allow_private: bool) -> Option<&'static str> {
    if let Some(why) = never(ip) {
        return Some(why);
    }
    if allow_private {
        return None;
    }
    special(ip).or_else(|| is_own(ip).then_some("an address of the hub itself"))
}

/// Addresses no check may use.
fn never(ip: IpAddr) -> Option<&'static str> {
    match ip {
        IpAddr::V4(v4) if v4.is_unspecified() => Some("the unspecified address"),
        IpAddr::V4(v4) if v4.is_multicast() || v4.is_broadcast() => Some("a multicast address"),
        IpAddr::V6(v6) if v6.is_unspecified() => Some("the unspecified address"),
        IpAddr::V6(v6) if v6.is_multicast() => Some("a multicast address"),
        _ => None,
    }
}

/// Ranges that are not the public internet.
fn special(ip: IpAddr) -> Option<&'static str> {
    match ip {
        IpAddr::V4(v4) => special_v4(v4),
        IpAddr::V6(v6) => special_v6(v6),
    }
}

fn special_v4(ip: Ipv4Addr) -> Option<&'static str> {
    let [a, b, c, _] = ip.octets();
    match (a, b, c) {
        (127, ..) => Some("a loopback address"),
        (10, ..) | (192, 168, _) => Some("a private address"),
        (172, 16..=31, _) => Some("a private address"),
        (169, 254, _) => Some("a link-local address"),
        (100, 64..=127, _) => Some("a shared (CGNAT) address"),
        (0, ..) => Some("a reserved address"),
        (192, 0, 0) => Some("a reserved address"),
        (192, 0, 2) | (198, 51, 100) | (203, 0, 113) => Some("a documentation address"),
        (198, 18..=19, _) => Some("a benchmarking address"),
        (240..=255, ..) => Some("a reserved address"),
        (224..=239, ..) => Some("a multicast address"),
        _ => None,
    }
}

fn special_v6(ip: Ipv6Addr) -> Option<&'static str> {
    let segments = ip.segments();
    if ip.is_loopback() {
        return Some("a loopback address");
    }
    if let Some(v4) = embedded_v4(ip) {
        return special_v4(v4).or(Some("an IPv6 form of an IPv4 address"));
    }
    match segments[0] {
        0xfc00..=0xfdff => Some("a unique-local address"),
        0xfe80..=0xfebf => Some("a link-local address"),
        0xfec0..=0xfeff => Some("a site-local address"),
        0x2001 if segments[1] == 0x0db8 => Some("a documentation address"),
        // Teredo can carry any IPv4 address, private ones included.
        0x2001 if segments[1] == 0 => Some("a Teredo address"),
        0x0100 if segments[1..4] == [0, 0, 0] => Some("a discard address"),
        0x0000 => Some("a reserved address"),
        _ => None,
    }
}

/// The IPv4 address inside an IPv4-mapped (`::ffff:a.b.c.d`), compatible
/// (`::a.b.c.d`), NAT64 (`64:ff9b::/96`) or 6to4 (`2002::/16`) address.
fn embedded_v4(ip: Ipv6Addr) -> Option<Ipv4Addr> {
    let s = ip.segments();
    let low = |hi: u16, lo: u16| Ipv4Addr::from((u32::from(hi) << 16) | u32::from(lo));
    match s {
        [0, 0, 0, 0, 0, 0xffff, hi, lo] | [0, 0, 0, 0, 0, 0, hi, lo] => Some(low(hi, lo)),
        [0x64, 0xff9b, 0, 0, 0, 0, hi, lo] => Some(low(hi, lo)),
        [0x2002, hi, lo, ..] => Some(low(hi, lo)),
        _ => None,
    }
}

/// Whether `ip` is an address of this host: the kernel picks `ip` itself
/// as the source to reach `ip`. A UDP connect only chooses a route; no
/// packet is sent.
pub(crate) fn is_own(ip: IpAddr) -> bool {
    let unspecified: IpAddr = match ip {
        IpAddr::V4(_) => Ipv4Addr::UNSPECIFIED.into(),
        IpAddr::V6(_) => Ipv6Addr::UNSPECIFIED.into(),
    };
    let Ok(socket) = UdpSocket::bind(SocketAddr::new(unspecified, 0)) else {
        return false;
    };
    socket.connect(SocketAddr::new(ip, 9)).is_ok()
        && socket.local_addr().is_ok_and(|local| local.ip() == ip)
}

/// Whether `host` is an IP literal or a host name of letters, digits and
/// hyphens in dot-separated labels (RFC 1123), at most 253 bytes.
pub(crate) fn is_host(host: &str) -> bool {
    if host.parse::<IpAddr>().is_ok() {
        return true;
    }
    let name = host.strip_suffix('.').unwrap_or(host);
    !name.is_empty()
        && name.len() <= 253
        && name.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
}

/// The addresses of `host` (an IP literal is taken as it is), looked up on
/// a helper thread so a hung resolver costs the check no more than
/// `timeout`.
pub(crate) fn resolve(host: &str, port: u16, timeout: Duration) -> Result<Vec<SocketAddr>, String> {
    if let Ok(ip) = host.parse::<IpAddr>() {
        return Ok(vec![SocketAddr::new(ip, port)]);
    }
    if !is_host(host) {
        return Err("the host is not a valid name".to_owned());
    }
    if LOOKUPS.fetch_add(1, Ordering::SeqCst) >= MAX_LOOKUPS {
        LOOKUPS.fetch_sub(1, Ordering::SeqCst);
        return Err("too many name lookups are still waiting for the resolver".to_owned());
    }
    let (sender, receiver) = mpsc::sync_channel(1);
    let name = host.to_owned();
    let spawned = thread::Builder::new()
        .name("lookup".into())
        .stack_size(LOOKUP_STACK)
        .spawn(move || {
            let found = (name.as_str(), port)
                .to_socket_addrs()
                .map(|addresses| addresses.take(MAX_ADDRESSES).collect::<Vec<_>>());
            LOOKUPS.fetch_sub(1, Ordering::SeqCst);
            let _ = sender.send(found);
        });
    if spawned.is_err() {
        LOOKUPS.fetch_sub(1, Ordering::SeqCst);
        return Err("the hub cannot start a name lookup".to_owned());
    }
    match receiver.recv_timeout(timeout) {
        Ok(Ok(addresses)) if addresses.is_empty() => Err(format!("{host} has no address")),
        Ok(Ok(addresses)) => Ok(addresses),
        Ok(Err(_)) => Err(format!("{host} does not resolve")),
        Err(_) => Err(format!("looking up {host} timed out")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(text: &str) -> IpAddr {
        text.parse().unwrap()
    }

    #[test]
    fn private_and_special_addresses_are_refused_without_the_users_consent() {
        for text in [
            "127.0.0.1",
            "10.1.2.3",
            "172.16.0.1",
            "172.31.255.255",
            "192.168.1.1",
            "169.254.169.254",
            "100.64.0.1",
            "0.1.2.3",
            "192.0.2.10",
            "198.18.0.1",
            "::1",
            "fd00::1",
            "fe80::1",
            "::ffff:127.0.0.1",
            "::ffff:169.254.169.254",
            "64:ff9b::a00:1",
            "2002:c0a8:0101::1",
            "2001:db8::1",
            "2001:0:4136:e378::1",
        ] {
            assert!(refusal(ip(text), false).is_some(), "{text} passed");
            assert!(
                refusal(ip(text), true).is_none(),
                "{text} refused with consent"
            );
        }
    }

    #[test]
    fn public_addresses_pass_and_some_are_refused_even_with_consent() {
        for text in ["93.184.215.14", "172.32.0.1", "2606:4700::1111", "1.1.1.1"] {
            assert_eq!(refusal(ip(text), false), None, "{text}");
        }
        for text in ["0.0.0.0", "255.255.255.255", "224.0.0.1", "::", "ff02::1"] {
            assert!(refusal(ip(text), true).is_some(), "{text} passed");
        }
    }

    #[test]
    fn the_hubs_own_address_is_recognised() {
        // The source address the system picks for a documentation address
        // is an address of this machine (no packet leaves).
        let socket = UdpSocket::bind("0.0.0.0:0").unwrap();
        if socket.connect("192.0.2.1:9").is_ok() {
            let local = socket.local_addr().unwrap().ip();
            assert!(is_own(local), "{local}");
        }
        assert!(!is_own(ip("192.0.2.77")));
    }

    #[test]
    fn a_name_is_resolved_once_and_vetted_as_a_whole() {
        let error = vetted("localhost", 80, false, Duration::from_secs(5)).unwrap_err();
        assert!(error.contains("loopback"), "{error}");
        let address = vetted("127.0.0.1", 80, true, Duration::from_secs(5)).unwrap();
        assert_eq!(address, "127.0.0.1:80".parse().unwrap());
        assert!(vetted("bad host", 80, true, Duration::from_secs(1)).is_err());
        assert!(vetted("-x.example", 80, true, Duration::from_secs(1)).is_err());
    }

    #[test]
    fn host_names_follow_rfc_1123() {
        assert!(is_host("example.org") && is_host("a-b.c1.example.") && is_host("::1"));
        assert!(!is_host("") && !is_host("a..b") && !is_host("a_b.example"));
        assert!(!is_host(&"a".repeat(64)) && !is_host("x y"));
    }
}
