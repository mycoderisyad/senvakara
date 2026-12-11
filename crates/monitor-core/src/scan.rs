//! Agentless reads of a host for the Monitoring section: the scan that
//! proposes components (MON-IMPL-12) and the live read of their resource
//! use (MON-IMPL-13).
//!
//! Both are one fixed shell script run in one read-only SSH exec as the
//! signed-in user, never with sudo, and both parsers here are pure and
//! tested from captured output. The scan only proposes: a
//! [`Proposal`] becomes a component when the user confirms it (ADR-043).
//! What the SSH user may not read is reported as [`Unseen`], never
//! dropped in silence: without the `docker` group, containers are proposed
//! by id with a note that their name needs the Docker gate or the group
//! (MON-SPIKE-03).
//!
//! A [`Locator`] is the only caller-side text that reaches a usage script;
//! it is checked against a strict character set and quoted.

mod docker;
mod locator;
mod ports;
mod propose;
mod script;
mod sections;
mod sites;
mod units;
mod usage;

#[cfg(test)]
mod tests;

pub use locator::{Locator, SiteServer, MAX_COMM_LEN};
pub use propose::{parse_scan, Proposal, ScanReport, Unseen};
pub use script::SCAN_SCRIPT;
pub use units::is_base_unit;
pub use usage::{parse_usage, usage_script, TargetRead, UsageRead};
