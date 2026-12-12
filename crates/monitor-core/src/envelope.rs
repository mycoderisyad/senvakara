//! Sentry envelope intake: parsing, authentication forms, limits (MON-IMPL-46).
//!
//! Error intake (ADR-047, MONITORING.md §7) is the one public listener of app
//! monitoring, so everything here treats the request as hostile. The listener
//! hands over a description of the request ([`Head`] and the body bytes) and
//! gets back a [`Decision`]: accepted with the normalised [`Event`], a CORS
//! preflight answer, or a refusal with its status and headers. Nothing here
//! touches a socket, a clock or a database: the caller keeps the
//! [`RateLimiter`] and passes the time.
//!
//! Order of checks, cheapest first, so that a refused request costs little:
//! route, rate per client address, body size, key from the header or the
//! query, decompression, envelope grammar, key from the envelope `dsn`, event
//! normalisation, rate per key. A refusal stores nothing.
//!
//! Sources: the published SDK development documentation (envelopes, envelope
//! items, transport authentication and compression, rate limiting, event
//! payloads) and the envelopes recorded in MON-SPIKE-06. No error tracker's
//! server code was read (MONITORING.md §11).

mod answer;
mod decide;
mod decode;
mod event;
mod parse;
mod rate;
mod route;

pub use answer::{Answer, Reason};
pub use decide::{check_head, decide, finish, Accepted, Decision};
pub use decode::{decode_body, Encoding};
pub use event::{
    normalize_event, Breadcrumb, Event, EventError, Exception, Frame, Level, Mechanism, Message,
    RequestInfo, Sdk, User,
};
pub use parse::{parse_envelope, Envelope, ItemKind};
pub use rate::{RateLimiter, RateVerdict};
pub use route::{parse_auth_header, parse_dsn, Head, ProjectKey, Route};

/// The limits intake enforces. [`Limits::default`] holds the values the hub
/// ships with; every one sits well above what the SDKs sent in MON-SPIKE-06
/// (largest envelope 59 KB, a Laravel event with a 61-frame trace) and below
/// what Sentry documents for its own service (1 MiB per event, 200 MiB per
/// envelope).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Limits {
    /// Bytes of the body as received, before decompression. Checked against
    /// `Content-Length` before the body is read and against the body itself.
    pub max_body: usize,
    /// Bytes of the envelope after decompression, enforced while inflating.
    pub max_envelope: usize,
    /// Bytes of one `event` item payload.
    pub max_event: usize,
    /// Items in one envelope, of any type.
    pub max_items: usize,
    /// Bytes of the envelope header line and of each item header line.
    pub max_header_line: usize,
    /// Envelopes from one client address (IPv4, or IPv6 /64) per minute.
    pub address_per_minute: u32,
    /// Burst allowed from one client address.
    pub address_burst: u32,
    /// Envelopes carrying an event, per project key, per minute.
    pub key_per_minute: u32,
    /// Burst allowed per project key.
    pub key_burst: u32,
    /// Addresses and keys the limiter tracks at once; bounds its memory.
    pub max_tracked: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_body: 1024 * 1024,
            max_envelope: 2 * 1024 * 1024,
            max_event: 1024 * 1024,
            max_items: 100,
            max_header_line: 16 * 1024,
            address_per_minute: 60,
            address_burst: 30,
            key_per_minute: 300,
            key_burst: 100,
            max_tracked: 4096,
        }
    }
}
