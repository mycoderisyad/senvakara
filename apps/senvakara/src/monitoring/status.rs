//! What a reading says about a component, and the state of an app rolled up from its
//! components: a word with its shape, never a colour alone.

use senvakara_app::monitoring::{ComponentUse, UseState};

/// Why a host is not read now, as the scheduler reported it.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum HostNote {
    /// Reading would need the user (a password, a passphrase, a host key to trust).
    Skipped(String),
    /// The last read failed; the next try is in `retry_in_secs`.
    Failed { reason: String, retry_in_secs: u64 },
}

/// The state of an app, of a host's read or of a component, worst first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Status {
    Problem,
    Unknown,
    Fine,
}

impl Status {
    /// The shape of `StatusMark`: a filled square, a ring or a filled dot.
    pub(super) fn tone(self) -> &'static str {
        match self {
            Status::Problem => "attention",
            Status::Unknown => "idle",
            Status::Fine => "live",
        }
    }

    pub(super) fn word(self) -> &'static str {
        match self {
            Status::Problem => "Problem",
            Status::Unknown => "No data",
            Status::Fine => "Fine",
        }
    }

    /// Where the state sorts: problems first when ascending.
    pub(super) fn rank(self) -> f64 {
        match self {
            Status::Problem => 0.0,
            Status::Unknown => 1.0,
            Status::Fine => 2.0,
        }
    }
}

/// What the last read of a component gave.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Reading {
    Running,
    Gone,
    NotSupported,
    NoAccess,
    /// A kind with no resource use of its own (a site).
    NotMeasured,
    /// Its host did not answer.
    Unreachable,
    /// Its host is not read without the user.
    Skipped,
    /// No read has come back yet.
    Waiting,
}

impl Reading {
    /// The reading of a component from its newest values and the note of its host. A host
    /// that is skipped or failed outranks values of an earlier read.
    pub(super) fn of(latest: Option<&ComponentUse>, note: Option<&HostNote>) -> Reading {
        match (note, latest) {
            (Some(HostNote::Failed { .. }), _) => Reading::Unreachable,
            (Some(HostNote::Skipped(_)), _) => Reading::Skipped,
            (None, None) => Reading::Waiting,
            (None, Some(latest)) => match latest.state {
                UseState::Measured => Reading::Running,
                UseState::Gone => Reading::Gone,
                UseState::NotSupported => Reading::NotSupported,
                UseState::Unavailable => Reading::NoAccess,
                UseState::NotMeasured => Reading::NotMeasured,
            },
        }
    }

    pub(super) fn word(self) -> &'static str {
        match self {
            Reading::Running => "Running",
            Reading::Gone => "Gone",
            Reading::NotSupported => "Not supported",
            Reading::NoAccess => "No access",
            Reading::NotMeasured => "Not measured",
            Reading::Unreachable => "Unreachable",
            Reading::Skipped => "Skipped",
            Reading::Waiting => "Waiting",
        }
    }

    /// What the reading means for its app; `None` for one that says nothing either way (a
    /// site is not measured at all).
    pub(super) fn status(self) -> Option<Status> {
        match self {
            Reading::Running => Some(Status::Fine),
            Reading::Gone | Reading::Unreachable => Some(Status::Problem),
            Reading::NotSupported | Reading::NoAccess | Reading::Skipped | Reading::Waiting => {
                Some(Status::Unknown)
            }
            Reading::NotMeasured => None,
        }
    }

    pub(super) fn tone(self) -> &'static str {
        self.status().unwrap_or(Status::Unknown).tone()
    }
}

/// The state of an app: the worst of its components. An app with no component, or with none
/// that can say anything, has no data.
pub(super) fn roll_up(readings: impl IntoIterator<Item = Reading>) -> Status {
    readings
        .into_iter()
        .filter_map(Reading::status)
        .min()
        .unwrap_or(Status::Unknown)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn latest(state: UseState) -> ComponentUse {
        ComponentUse {
            component_id: "c".into(),
            host_id: "h".into(),
            state,
            reason: None,
            cpu_percent: None,
            memory_bytes: None,
            memory_limit: None,
            pids: None,
            read_bytes_per_sec: None,
            write_bytes_per_sec: None,
            approximate: false,
        }
    }

    #[test]
    fn an_app_is_as_bad_as_its_worst_component() {
        use Reading::*;
        assert_eq!(roll_up([Running, Running]), Status::Fine);
        assert_eq!(roll_up([Running, Waiting]), Status::Unknown);
        assert_eq!(roll_up([Running, NoAccess, Gone]), Status::Problem);
        assert_eq!(roll_up([Skipped, Unreachable]), Status::Problem);
    }

    #[test]
    fn an_app_with_nothing_to_say_has_no_data() {
        assert_eq!(roll_up([]), Status::Unknown);
        // A site is never measured: alone it says nothing, beside a service it changes nothing.
        assert_eq!(roll_up([Reading::NotMeasured]), Status::Unknown);
        assert_eq!(
            roll_up([Reading::NotMeasured, Reading::Running]),
            Status::Fine
        );
    }

    #[test]
    fn a_reading_follows_the_state_of_the_read() {
        let of = |state| Reading::of(Some(&latest(state)), None);
        assert_eq!(of(UseState::Measured), Reading::Running);
        assert_eq!(of(UseState::Gone), Reading::Gone);
        assert_eq!(of(UseState::NotSupported), Reading::NotSupported);
        assert_eq!(of(UseState::Unavailable), Reading::NoAccess);
        assert_eq!(of(UseState::NotMeasured), Reading::NotMeasured);
        assert_eq!(Reading::of(None, None), Reading::Waiting);
    }

    #[test]
    fn a_host_that_is_not_read_outranks_older_values() {
        let old = latest(UseState::Measured);
        let skipped = HostNote::Skipped("No saved password".into());
        let failed = HostNote::Failed {
            reason: "timeout".into(),
            retry_in_secs: 10,
        };
        assert_eq!(Reading::of(Some(&old), Some(&skipped)), Reading::Skipped);
        assert_eq!(Reading::of(None, Some(&failed)), Reading::Unreachable);
    }

    #[test]
    fn every_state_has_a_word_and_a_shape_of_its_own() {
        let all = [Status::Problem, Status::Unknown, Status::Fine];
        for (index, status) in all.iter().enumerate() {
            for other in &all[index + 1..] {
                assert_ne!(status.word(), other.word());
                assert_ne!(status.tone(), other.tone());
            }
        }
        assert!(Status::Problem.rank() < Status::Unknown.rank());
        assert!(Status::Unknown.rank() < Status::Fine.rank());
    }
}
