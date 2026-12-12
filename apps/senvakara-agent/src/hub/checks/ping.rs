//! Ping checks: one ICMP echo over an unprivileged ICMP socket
//! (`SOCK_DGRAM`, `IPPROTO_ICMP` or `IPPROTO_ICMPV6`), which Linux allows to
//! the groups in `net.ipv4.ping_group_range`. No raw socket, no `unsafe`
//! (socket2's safe API), no `ping` program. Where the kernel refuses the
//! socket the check is reported as not run, with what to change.
//!
//! The kernel fills in the echo identifier and checks the reply belongs to
//! this socket; the sequence number is checked here.

use std::net::SocketAddr;
use std::time::Duration;

/// Sends one echo request to `address` and waits for the reply.
///
/// `Ok(Ok(ms))` when a reply came, `Ok(Err(reason))` when none came (the
/// check is down), `Err(reason)` when this host cannot ping without root
/// (the check did not run).
#[cfg(target_os = "linux")]
pub(crate) fn echo(address: SocketAddr, timeout: Duration) -> Result<Result<u32, String>, String> {
    use socket2::{Domain, Protocol, Socket, Type};
    use std::io::{ErrorKind, Read};
    use std::time::Instant;

    let (domain, protocol, request, reply) = match address {
        SocketAddr::V4(_) => (Domain::IPV4, Protocol::ICMPV4, 8u8, 0u8),
        SocketAddr::V6(_) => (Domain::IPV6, Protocol::ICMPV6, 128u8, 129u8),
    };
    let socket = match Socket::new(domain, Type::DGRAM, Some(protocol)) {
        Ok(socket) => socket,
        Err(error) if error.kind() == ErrorKind::PermissionDenied => {
            return Err(NOT_ALLOWED.to_owned());
        }
        Err(_) => return Err("this host cannot open an ICMP socket".to_owned()),
    };
    let sequence: u16 = 1;
    let mut packet = [request, 0, 0, 0, 0, 0, 0, 1, b's', b'v', b'k', b'a'];
    packet[6..8].copy_from_slice(&sequence.to_be_bytes());
    if domain == Domain::IPV4 {
        let sum = checksum(&packet);
        packet[2..4].copy_from_slice(&sum.to_be_bytes());
    }
    socket
        .set_read_timeout(Some(timeout))
        .map_err(|_| "the ICMP socket cannot be set up".to_owned())?;
    let started = Instant::now();
    if socket.send_to(&packet, &address.into()).is_err() {
        return Ok(Err("the echo request cannot be sent".to_owned()));
    }
    let mut buffer = [0u8; 128];
    loop {
        let Some(left) = timeout.checked_sub(started.elapsed()) else {
            return Ok(Err(format!("no reply within {} s", timeout.as_secs())));
        };
        let _ = socket.set_read_timeout(Some(left.max(Duration::from_millis(1))));
        // socket2's `Read` receives into an initialised buffer.
        let read = match (&socket).read(&mut buffer) {
            Ok(read) => read.min(buffer.len()),
            Err(_) => return Ok(Err(format!("no reply within {} s", timeout.as_secs()))),
        };
        let bytes = &buffer[..read];
        if bytes.len() >= 8 && bytes[0] == reply && bytes[6..8] == sequence.to_be_bytes() {
            let elapsed = u32::try_from(started.elapsed().as_millis()).unwrap_or(u32::MAX);
            return Ok(Ok(elapsed));
        }
    }
}

#[cfg(not(target_os = "linux"))]
pub(crate) fn echo(
    _address: SocketAddr,
    _timeout: Duration,
) -> Result<Result<u32, String>, String> {
    Err("ping checks run on a Linux hub only".to_owned())
}

/// Why ping is refused on this host.
#[cfg(target_os = "linux")]
const NOT_ALLOWED: &str = "this host does not allow ping without root; add the \
     agent's group to net.ipv4.ping_group_range to use ping checks";

/// The internet checksum (RFC 1071) of an ICMPv4 message.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn checksum(bytes: &[u8]) -> u16 {
    let mut sum: u32 = bytes
        .chunks(2)
        .map(|pair| u32::from(u16::from_be_bytes([pair[0], *pair.get(1).unwrap_or(&0)])))
        .sum();
    while sum > 0xffff {
        sum = (sum & 0xffff) + (sum >> 16);
    }
    !(sum as u16)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_checksum_of_a_message_with_its_checksum_is_zero() {
        let mut packet = [8u8, 0, 0, 0, 0, 0, 0, 1, b's', b'v', b'k', b'a'];
        let sum = checksum(&packet);
        packet[2..4].copy_from_slice(&sum.to_be_bytes());
        assert_eq!(checksum(&packet), 0);
        assert_eq!(checksum(&[0xff]), !0xff00);
    }
}
