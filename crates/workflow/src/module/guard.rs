//! The guard of a module that can lock the user out (plan WF §4, ADR-031):
//! what the manifest's `[guard]` table holds and the rules a guarded module
//! must keep.
//!
//! A guarded step has two phases (amended 2026-12-04): `prepare.sh` does the
//! slow, harmless part (installing packages) before the rollback is
//! scheduled, then `apply.sh` makes the risky change under the guard with a
//! time limit of its own, [`Guard::apply_secs`], well inside the window.

use super::{Executor, Manifest, ParamKind, Permission};
use serde::Deserialize;
use std::collections::BTreeMap;

/// Allowed range of [`Guard::rollback_secs`].
pub const GUARD_SECS: std::ops::RangeInclusive<u32> = 60..=900;

/// Seconds the window keeps after the longest guarded apply, for the check
/// after it and the new sign-in that cancels the rollback.
pub const GUARD_CONFIRM_SECS: u32 = 60;

/// Anti-lockout for a change to SSH or the firewall (plan WF §4): before
/// `apply.sh` the host schedules `rollback.sh`; Senvakara cancels it only
/// after it signed in again on a new connection. If it cannot, the host
/// undoes the change by itself.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Guard {
    /// Seconds after which the host rolls back.
    #[serde(default = "default_rollback_secs")]
    pub rollback_secs: u32,
    /// Time limit of the guarded `apply.sh`, in seconds. At most
    /// `rollback_secs` minus [`GUARD_CONFIRM_SECS`], so the rollback never
    /// starts while the change is still being made.
    pub apply_secs: u32,
    /// A `port` parameter holding the SSH port after the change; the new
    /// connection uses it, and Hosts follows once it worked.
    #[serde(default)]
    pub port_param: Option<String>,
}

fn default_rollback_secs() -> u32 {
    180
}

impl Guard {
    /// The longest `apply_secs` this guard's window allows.
    pub fn max_apply_secs(&self) -> u32 {
        self.rollback_secs.saturating_sub(GUARD_CONFIRM_SECS)
    }
}

pub(super) fn check_guard(
    m: &Manifest,
    guard: &Guard,
    files: &BTreeMap<String, String>,
) -> Result<(), String> {
    if m.executor != Executor::SshScript || m.user_scripts {
        return Err(format!(
            "module {}: only bundled ssh_script modules are guarded",
            m.id
        ));
    }
    if !files.contains_key("rollback.sh") || !files.contains_key("check.sh") {
        return Err(format!(
            "module {}: a guarded module needs check.sh and rollback.sh",
            m.id
        ));
    }
    if !m.needs.contains(&Permission::Root) || !m.needs.contains(&Permission::Network) {
        return Err(format!(
            "module {}: a guarded module needs root and network",
            m.id
        ));
    }
    if !GUARD_SECS.contains(&guard.rollback_secs) {
        return Err(format!("module {}: rollback_secs out of range", m.id));
    }
    if guard.apply_secs == 0 || guard.apply_secs > guard.max_apply_secs() {
        return Err(format!(
            "module {}: apply_secs must be 1 to {} (rollback_secs minus {GUARD_CONFIRM_SECS} s), so the rollback never starts while apply.sh still runs",
            m.id,
            guard.max_apply_secs()
        ));
    }
    if let Some(port) = &guard.port_param {
        let is_port = m
            .params
            .iter()
            .any(|p| &p.name == port && p.kind == ParamKind::Port);
        if !is_port {
            return Err(format!(
                "module {}: port_param must name a port parameter",
                m.id
            ));
        }
    }
    Ok(())
}

/// `prepare.sh` (and its variants) only exists in a guarded module: it is
/// the part of the step that runs before the rollback is scheduled.
pub(super) fn check_prepare(m: &Manifest, files: &BTreeMap<String, String>) -> Result<(), String> {
    let has_prepare = files
        .keys()
        .any(|f| crate::variant::split_script_name(f).is_some_and(|(b, _)| b == "prepare.sh"));
    if has_prepare && m.guard.is_none() {
        return Err(format!(
            "module {}: prepare.sh belongs to a guarded module",
            m.id
        ));
    }
    Ok(())
}
