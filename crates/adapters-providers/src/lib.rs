//! The app's one HTTPS client and the read-only adapters for the hosting
//! providers a user connects (ADR-032, amended by ADR-046; MONITORING §9).
//!
//! [`https`] is the only code in the app that sends an HTTPS request; the
//! GitHub adapter uses it too. Requests go only to the hosts of
//! [`https::Host`]. The provider modules read with a token the user pasted;
//! none of them writes. Blocking: the caller runs every call off the UI
//! thread and passes the token, read from the OS credential store, to that
//! call as an [`https::Token`]. No token is ever kept here, written to a
//! log, or put into an [`Error`] or a `Debug` output.

mod api;
pub mod cloudflare;
mod error;
pub mod https;
mod model;
pub mod supabase;
mod text;
mod time;
pub mod vercel;
mod wire;

pub use api::RateLimit;
pub use error::Error;
pub use model::{DeployState, Deployment, Level, Listed, LogLine, TokenCheck, Window};
