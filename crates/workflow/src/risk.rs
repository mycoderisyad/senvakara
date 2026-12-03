//! Risk classes of node actions (WF-PROD-24): how much can go wrong when an
//! action runs, and why, so the run confirmation can say it in plain words.
//! Derived from the manifest: the guard, the permissions in `needs`, user
//! scripts and the kind of action; a manifest's `risk` replaces the level but
//! keeps the reasons.

use crate::module::{Executor, Module, Permission};
use crate::plan::Plan;
use crate::Catalog;
use serde::{Deserialize, Serialize};

/// How much an action can break.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Risk {
    Low,
    Medium,
    High,
}

impl Risk {
    /// The name used in manifests and stored data; the same as the JSON form.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
        }
    }

    /// The words a confirmation shows.
    pub fn label(self) -> &'static str {
        match self {
            Self::Low => "Low risk",
            Self::Medium => "Medium risk",
            Self::High => "High risk",
        }
    }
}

/// What is done to a node. `Start`, `Stop` and `Restart` belong to the node
/// actions of ADR-038.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    Apply,
    Remove,
    Start,
    Stop,
    Restart,
}

/// The risk of one action and the reasons for it, as short phrases.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RiskNote {
    pub level: Risk,
    pub reasons: Vec<&'static str>,
}

/// The risk of one node of a run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct NodeRisk {
    pub node_id: String,
    pub module: String,
    pub level: Risk,
    pub reasons: Vec<&'static str>,
}

pub const REASON_GUARD: &str = "can cut off SSH access; a rollback timer is armed";
pub const REASON_GUARD_SERVICE: &str = "can cut off SSH access";
pub const REASON_USER_SCRIPT: &str = "your own script runs as written";
pub const REASON_SHELL: &str = "runs commands that Senvakara did not write";
pub const REASON_NETWORK: &str = "changes network settings or opens ports";
pub const REASON_INSTALL: &str = "installs or removes software";
pub const REASON_ROOT: &str = "runs as root (sudo)";
pub const REASON_REMOVE: &str = "removes the service; data is kept";
pub const REASON_STOP: &str = "the service stays down until it is started again";
pub const REASON_RESTART: &str = "the service is briefly unavailable";
pub const REASON_READ_ONLY: &str = "only reads; changes nothing";
pub const REASON_WRITES_FILES: &str = "writes files on the target host";

/// Collects a level and its reasons, never lowering the level.
struct Tally {
    level: Risk,
    reasons: Vec<&'static str>,
}

impl Tally {
    fn raise(&mut self, level: Risk, reason: &'static str) {
        self.level = self.level.max(level);
        if !self.reasons.contains(&reason) {
            self.reasons.push(reason);
        }
    }
}

/// The risk of doing `action` to a node of `module`.
pub fn risk(module: &Module, action: Action) -> RiskNote {
    let m = &module.manifest;
    // Copy files is carried out by Senvakara, yet it writes on a host.
    if m.id == crate::copy::COPY_FILES {
        return RiskNote {
            level: m.risk.unwrap_or(Risk::Medium),
            reasons: vec![REASON_WRITES_FILES],
        };
    }
    let mut tally = Tally {
        level: Risk::Low,
        reasons: Vec::new(),
    };
    // A probe, a wait, a machine anchor and a GitHub repository (read
    // through the API) change nothing on a machine.
    let reads_only = module.is_monitor()
        || matches!(
            m.executor,
            Executor::Anchor | Executor::Builtin | Executor::Github
        );
    if reads_only {
        tally.reasons.push(REASON_READ_ONLY);
    } else {
        if m.guard.is_some() {
            match action {
                Action::Apply | Action::Remove => tally.raise(Risk::High, REASON_GUARD),
                Action::Stop | Action::Restart => tally.raise(Risk::High, REASON_GUARD_SERVICE),
                Action::Start => {}
            }
        }
        if m.user_scripts {
            tally.raise(Risk::High, REASON_USER_SCRIPT);
        }
        for need in &m.needs {
            match need {
                Permission::Shell => tally.raise(Risk::High, REASON_SHELL),
                Permission::Network => tally.raise(Risk::High, REASON_NETWORK),
                Permission::Install => tally.raise(Risk::Medium, REASON_INSTALL),
                Permission::Root => tally.raise(Risk::Medium, REASON_ROOT),
            }
        }
        match action {
            Action::Remove => tally.raise(Risk::Medium, REASON_REMOVE),
            Action::Stop => tally.raise(Risk::Medium, REASON_STOP),
            Action::Restart => tally.raise(Risk::Medium, REASON_RESTART),
            Action::Apply | Action::Start => {}
        }
    }
    RiskNote {
        level: m.risk.unwrap_or(tally.level),
        reasons: tally.reasons,
    }
}

/// The risk of applying every step of `plan`: the highest level and one note
/// per step, in plan order. A step that runs as root through its own switch
/// (a custom script) counts as root too.
pub fn run_risk(plan: &Plan, catalog: &Catalog) -> (Risk, Vec<NodeRisk>) {
    let mut notes = Vec::with_capacity(plan.steps.len());
    for step in &plan.steps {
        let Some(module) = catalog.get(&step.module) else {
            continue;
        };
        let mut note = risk(module, Action::Apply);
        if step.needs_root && module.manifest.risk.is_none() {
            note.level = note.level.max(Risk::Medium);
            if !note.reasons.contains(&REASON_ROOT) {
                note.reasons.push(REASON_ROOT);
            }
        }
        notes.push(NodeRisk {
            node_id: step.id.clone(),
            module: step.module.clone(),
            level: note.level,
            reasons: note.reasons,
        });
    }
    let level = notes.iter().map(|n| n.level).max().unwrap_or(Risk::Low);
    (level, notes)
}

#[cfg(test)]
mod tests;
