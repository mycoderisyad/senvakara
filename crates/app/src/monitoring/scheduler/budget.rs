//! How often and how much the scheduler may read.

use std::time::Duration;

use serde::{Deserialize, Serialize};

/// The budget of the agentless reads.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Budget {
    /// Time between two reads of a host. At least [`MIN_INTERVAL`].
    pub interval: Duration,
    /// Reads in flight at once, over all hosts. At least 1.
    pub max_concurrent: usize,
    /// Longest wait after failed reads.
    pub max_backoff: Duration,
    /// Longest a read may take.
    pub read_timeout: Duration,
}

/// The shortest interval a budget may ask for.
pub const MIN_INTERVAL: Duration = Duration::from_secs(2);

impl Default for Budget {
    fn default() -> Self {
        Budget {
            interval: Duration::from_secs(5),
            max_concurrent: 4,
            max_backoff: Duration::from_secs(300),
            read_timeout: Duration::from_secs(20),
        }
    }
}

impl Budget {
    pub(super) fn clamped(self) -> Self {
        Budget {
            interval: self.interval.max(MIN_INTERVAL),
            max_concurrent: self.max_concurrent.clamp(1, 64),
            max_backoff: self.max_backoff.max(self.interval.max(MIN_INTERVAL)),
            read_timeout: self.read_timeout.max(Duration::from_secs(1)),
        }
    }
}

/// Wait after `failures` failed reads in a row.
pub(crate) fn backoff(budget: &Budget, failures: u32) -> Duration {
    let factor = 2u32.saturating_pow(failures.min(16));
    budget
        .interval
        .saturating_mul(factor)
        .min(budget.max_backoff)
}
