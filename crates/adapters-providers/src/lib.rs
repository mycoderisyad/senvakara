//! The app's one HTTPS client and the read-only adapters for the hosting
//! providers a user connects (ADR-032, amended by ADR-046).
//!
//! [`https`] is the only code in the app that sends an HTTPS request; the
//! GitHub adapter uses it too. Requests go only to the hosts of
//! [`https::Host`]. Blocking: the caller runs every call off the UI thread
//! and passes the token, read from the OS credential store, to that call
//! as an [`https::Token`]. No token is ever kept here, written to a log,
//! or put into an error or a `Debug` output.

pub mod https;
mod text;
