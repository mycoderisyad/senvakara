//! TCP port and DNS checks.

use std::net::{IpAddr, TcpStream};
use std::time::{Duration, Instant};

use super::vet;

/// Connects to `host:port` (vetted) and closes again; the time is the
/// connect.
pub(crate) fn tcp(
    host: &str,
    port: u16,
    allow_private: bool,
    timeout: Duration,
) -> Result<u32, String> {
    let address = vet::vetted(host, port, allow_private, timeout)?;
    let started = Instant::now();
    let stream = TcpStream::connect_timeout(&address, timeout)
        .map_err(|error| super::connect_error(&error))?;
    let elapsed = u32::try_from(started.elapsed().as_millis()).unwrap_or(u32::MAX);
    drop(stream);
    Ok(elapsed)
}

/// Resolves `name` with the system resolver; with `expect`, one of the
/// addresses must be it. Only a lookup, so the SSRF rule does not apply:
/// nothing is connected to.
pub(crate) fn dns(name: &str, expect: Option<IpAddr>, timeout: Duration) -> Result<u32, String> {
    let started = Instant::now();
    let found = vet::resolve(name, 0, timeout)?;
    let elapsed = u32::try_from(started.elapsed().as_millis()).unwrap_or(u32::MAX);
    match expect {
        Some(expected) if !found.iter().any(|address| address.ip() == expected) => {
            Err(format!("{name} does not resolve to {expected}"))
        }
        _ => Ok(elapsed),
    }
}
