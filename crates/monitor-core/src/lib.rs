//! App monitoring without I/O (MONITORING.md §5, ADR-042 to ADR-048).
//!
//! Every function here takes text or bytes and returns typed values, so the
//! agent (reading a file on its host) and the desktop (reading the same file
//! over SSH) share one implementation and are tested from fixtures.

pub mod access;
pub mod cgroup;
pub mod envelope;
pub mod grouping;
pub mod logline;
pub mod logquery;
pub mod model;
pub mod procfs;
pub mod protocol;
pub mod rules;
pub mod scan;
pub mod scrub;
pub mod security;
pub mod sourcemap;
pub mod uptime;
