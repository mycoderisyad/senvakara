//! Why a node failed and whether a run tries it again (ADR-036). The rule
//! is narrow on purpose: a retry must never start a second copy of a script
//! that may still be running.

use crate::graph::Retry;
use crate::module::Module;
use serde::{Deserialize, Serialize};
use std::time::Duration;

/// Waits before the first and the second automatic retry of a refusal.
const REFUSED_WAITS: [Duration; 2] = [Duration::from_secs(2), Duration::from_secs(8)];

/// How a node ended when it did not succeed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FailureKind {
    /// The script ran and exited with an error.
    Exit,
    /// The node ran past its time limit.
    Timeout,
    /// The connection dropped while the script ran, so its fate is unknown.
    Lost,
    /// The user stopped the run.
    Cancelled,
    /// The machine refused the connection before the script started.
    Refused,
    /// The machine does not support what the node needs.
    Unsupported,
    /// A check before the change said the node must not run.
    Precondition,
    /// The node's condition did not hold, so it did not run.
    ConditionFalse,
    /// The sudo password was wrong or missing.
    SudoAuth,
}

impl FailureKind {
    /// The name used in logs and stored results; the same as the JSON form.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Exit => "exit",
            Self::Timeout => "timeout",
            Self::Lost => "lost",
            Self::Cancelled => "cancelled",
            Self::Refused => "refused",
            Self::Unsupported => "unsupported",
            Self::Precondition => "precondition",
            Self::ConditionFalse => "condition_false",
            Self::SudoAuth => "sudo_auth",
        }
    }
}

/// What about a node decides whether a failed exit is retried.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RetryFacts {
    /// The node's opt-in retry.
    pub retry: Option<Retry>,
    /// The module ships a `check.sh`, so running again is safe to judge.
    pub has_check: bool,
    /// The module changes SSH or the firewall under a guard.
    pub guarded: bool,
    /// The scripts are the user's own.
    pub user_scripts: bool,
}

impl RetryFacts {
    /// The facts of a node that runs `module` with the given `retry`.
    pub fn of(retry: Option<Retry>, module: &Module) -> Self {
        Self {
            retry,
            has_check: module.files.contains_key("check.sh"),
            guarded: module.manifest.guard.is_some(),
            user_scripts: module.manifest.user_scripts,
        }
    }
}

/// How long to wait before trying a node again after it failed, or `None`
/// when it is not tried again. `attempt` counts the runs so far, starting at
/// 1 for the run that just failed.
///
/// - `Refused` is retried twice by itself, after 2 and then 8 seconds.
/// - `Exit` is retried only when the node opted in, up to `max` times with
///   its `backoff_secs`, and its module has a `check.sh`, is not guarded and
///   does not run user scripts.
/// - Everything else is never retried: after `Timeout` or `Lost` the script
///   may still be alive on the machine.
pub fn retry_allowed(kind: FailureKind, attempt: u8, facts: &RetryFacts) -> Option<Duration> {
    match kind {
        FailureKind::Refused => REFUSED_WAITS
            .get(usize::from(attempt.checked_sub(1)?))
            .copied(),
        FailureKind::Exit => {
            let retry = facts.retry?;
            let safe = facts.has_check && !facts.guarded && !facts.user_scripts;
            (safe && (1..=retry.max).contains(&attempt))
                .then(|| Duration::from_secs(u64::from(retry.backoff_secs)))
        }
        FailureKind::Timeout
        | FailureKind::Lost
        | FailureKind::Cancelled
        | FailureKind::Unsupported
        | FailureKind::Precondition
        | FailureKind::ConditionFalse
        | FailureKind::SudoAuth => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Catalog;

    const ALL: [FailureKind; 9] = [
        FailureKind::Exit,
        FailureKind::Timeout,
        FailureKind::Lost,
        FailureKind::Cancelled,
        FailureKind::Refused,
        FailureKind::Unsupported,
        FailureKind::Precondition,
        FailureKind::ConditionFalse,
        FailureKind::SudoAuth,
    ];

    fn facts(retry: Option<Retry>) -> RetryFacts {
        RetryFacts {
            retry,
            has_check: true,
            guarded: false,
            user_scripts: false,
        }
    }

    fn twice() -> Option<Retry> {
        Some(Retry {
            max: 2,
            backoff_secs: 30,
        })
    }

    fn secs(n: u64) -> Option<Duration> {
        Some(Duration::from_secs(n))
    }

    #[test]
    fn a_refused_connection_is_retried_exactly_twice_whatever_the_node_says() {
        for node in [facts(None), facts(twice())] {
            assert_eq!(retry_allowed(FailureKind::Refused, 1, &node), secs(2));
            assert_eq!(retry_allowed(FailureKind::Refused, 2, &node), secs(8));
            assert_eq!(retry_allowed(FailureKind::Refused, 3, &node), None);
            assert_eq!(retry_allowed(FailureKind::Refused, 0, &node), None);
        }
        // Even a guarded user script is safe to retry: nothing ran yet.
        let risky = RetryFacts {
            retry: None,
            has_check: false,
            guarded: true,
            user_scripts: true,
        };
        assert_eq!(retry_allowed(FailureKind::Refused, 1, &risky), secs(2));
    }

    #[test]
    fn a_failed_exit_is_retried_only_on_opt_in_for_a_safe_module() {
        let opted = facts(twice());
        assert_eq!(retry_allowed(FailureKind::Exit, 1, &opted), secs(30));
        assert_eq!(retry_allowed(FailureKind::Exit, 2, &opted), secs(30));
        assert_eq!(retry_allowed(FailureKind::Exit, 3, &opted), None);
        assert_eq!(retry_allowed(FailureKind::Exit, 0, &opted), None);

        assert_eq!(retry_allowed(FailureKind::Exit, 1, &facts(None)), None);
        let without_check = RetryFacts {
            has_check: false,
            ..opted
        };
        assert_eq!(retry_allowed(FailureKind::Exit, 1, &without_check), None);
        let guarded = RetryFacts {
            guarded: true,
            ..opted
        };
        assert_eq!(retry_allowed(FailureKind::Exit, 1, &guarded), None);
        let user = RetryFacts {
            user_scripts: true,
            ..opted
        };
        assert_eq!(retry_allowed(FailureKind::Exit, 1, &user), None);
    }

    #[test]
    fn every_other_failure_is_never_retried() {
        let opted = facts(twice());
        for kind in ALL {
            if matches!(kind, FailureKind::Exit | FailureKind::Refused) {
                continue;
            }
            for attempt in 0..=4 {
                assert_eq!(retry_allowed(kind, attempt, &opted), None, "{kind:?}");
            }
        }
    }

    #[test]
    fn failure_kinds_have_stable_names() {
        for kind in ALL {
            let json = serde_json::to_string(&kind).unwrap();
            assert_eq!(json, format!("\"{}\"", kind.as_str()));
            assert_eq!(serde_json::from_str::<FailureKind>(&json).unwrap(), kind);
        }
    }

    #[test]
    fn facts_come_from_the_module() {
        let catalog = Catalog::bundled().unwrap();
        let script = catalog.get("automation.custom_script").unwrap();
        let facts = RetryFacts::of(twice(), script);
        assert!(facts.user_scripts);
        assert!(!facts.guarded);
        let ssh = catalog.get("security.ssh_hardening").unwrap();
        assert!(RetryFacts::of(None, ssh).guarded);
    }
}
