//! Frames and handshake between the desktop and the agent (MON-IMPL-34,
//! ADR-044, `docs/API.md` §12).
//!
//! The wire format is the one MON-SPIKE-02 tried on real hosts: a `u32`
//! little-endian length, a kind byte, a `u32` little-endian request id and a
//! payload. Handshake and control payloads are binary; requests, responses
//! and series chunks are JSON. Everything here is pure (bytes in, typed
//! values out), so the agent, its `query` relay and the desktop share one
//! implementation and the tests need no socket.
//!
//! A conversation: the desktop sends [`Hello`] with id 0; the agent answers
//! [`Welcome`] or [`Mismatch`] (then closes). After a welcome the desktop
//! sends requests with ids of its choice; each is answered by one RESPONSE
//! or ERROR, or by CHUNK frames closed by one END. CANCEL stops a stream,
//! PING is answered by PONG.

mod alerts;
mod binary;
mod containers;
mod control;
mod frame;
mod handshake;
mod hub;
mod logs;
mod messages;
mod secret;
mod units;

pub use alerts::{
    AlertAckParams, AlertChangeAnswer, AlertMuteParams, HostRule, RuleStateEntry, RuleSummary,
    RulesGetAnswer, RulesPutAnswer, RulesPutParams, MAX_HOST_RULES, MAX_RULE_SUBJECTS,
};
pub use binary::PayloadError;
pub use containers::{ContainerEntry, ContainersAnswer, GateState, MAX_CONTAINERS};
pub use control::{
    cancel_frame, decode_nonce, ping_frame, pong_frame, End, EndStatus, ErrorCode, ErrorReply,
};
pub use frame::{Decoder, Frame, FrameError, Kind};
pub use handshake::{answer_hello, negotiate, Hello, Mismatch, Older, VersionRange, Welcome};
pub use hub::*;
pub use logs::{
    LogSource, LogsChunk, LogsRecent, LogsRecentParams, LogsSearchParams, SourceState,
    SourceStatus, SourceTarget, SourcesGetAnswer, SourcesPutAnswer, SourcesPutParams,
    DEFAULT_SEARCH_LINES, MAX_SEARCH_LINES, MAX_SOURCES, MAX_SOURCE_ID,
};
pub use messages::{
    from_payload, to_payload, AgentInfo, Event, EventsPage, EventsSinceParams, Point, Request,
    RequestError, Role, SeriesChunk, SeriesEntry, SeriesList, SeriesReadParams, StoreInfo, Tier,
    TierChoice, MAX_EVENTS_PER_PAGE,
};
pub use secret::{Redacted, SecretHash, WriteAuth, SECRET_LEN};
pub use units::{from_fixed, series_unit, signal_scale, to_fixed, Derived, SeriesUnit};

/// First bytes of every HELLO, WELCOME and MISMATCH payload. A peer whose
/// first answer lacks them is not an agent (a forced command, a banner).
pub const MAGIC: [u8; 4] = *b"SVKA";

/// Largest frame body (kind, id and payload), in both directions. Checked
/// before anything is allocated for the frame.
pub const MAX_FRAME_LEN: u32 = 1_048_576;

/// Smallest frame body: a kind byte and a request id.
pub const MIN_FRAME_LEN: u32 = 5;

/// Request id of the connection itself: handshake, ping and errors that end
/// the connection.
pub const CONNECTION_ID: u32 = 0;

/// Requests one connection may have open at once; more are answered with
/// [`ErrorCode::Busy`].
pub const MAX_IN_FLIGHT: usize = 32;

/// Protocol versions this build speaks.
pub const SUPPORTED: VersionRange = VersionRange { min: 1, max: 1 };
