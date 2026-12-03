//! What a workflow run reports while it goes (ADR-036): typed step events
//! with the attempt, timing, exit status and failure kind, log lines tied to
//! their step, and the end of the run. [`FlowEvent`] is the older, plainer
//! form that recipes and the current run tab read; `From` turns one into the
//! other without losing anything those readers use.

use crate::flow::FlowEvent;
use senvakara_workflow::FailureKind;
use serde::{Deserialize, Serialize};

/// Where a step stands. The names are the ones stored in `workflow_steps`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum StepStatus {
    Pending,
    Running,
    Succeeded,
    Failed,
    Skipped,
    Cancelled,
}

impl StepStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Running => "running",
            Self::Succeeded => "succeeded",
            Self::Failed => "failed",
            Self::Skipped => "skipped",
            Self::Cancelled => "cancelled",
        }
    }
}

/// What a dry run found for one step (ADR-036): the answer of its read-only
/// `check.sh`, or why there was none.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DryVerdict {
    /// `check.sh` exited 10: a real run would change something.
    WillChange,
    /// `check.sh` exited 0: nothing to do.
    UpToDate,
    /// The module does not support the host's system.
    Unsupported,
    /// Nothing tells: no `check.sh`, a custom script without a check, or a
    /// step that is not checked in a dry run (phone, GitHub, wait). The
    /// step's detail says which.
    Unknown,
}

impl DryVerdict {
    /// The stored name; the same as the JSON form.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::WillChange => "will_change",
            Self::UpToDate => "up_to_date",
            Self::Unsupported => "unsupported",
            Self::Unknown => "unknown",
        }
    }

    /// The words a run tab shows.
    pub fn label(self) -> &'static str {
        match self {
            Self::WillChange => "Will change",
            Self::UpToDate => "Up to date",
            Self::Unsupported => "Unsupported",
            Self::Unknown => "Unknown",
        }
    }

    /// The verdict stored under `name`, if it is one.
    pub fn parse(name: &str) -> Option<Self> {
        [
            Self::WillChange,
            Self::UpToDate,
            Self::Unsupported,
            Self::Unknown,
        ]
        .into_iter()
        .find(|v| v.as_str() == name)
    }
}

/// How a whole run ended. The names are the ones stored in `workflow_runs`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RunStatus {
    Succeeded,
    Failed,
    Cancelled,
}

impl RunStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Succeeded => "succeeded",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum RunEvent {
    /// A step changed state. A step that is tried again reports `Running`
    /// once per attempt.
    Step {
        /// Position in the run's plan; the key of the step in the run tab
        /// and in `workflow_steps`.
        ordinal: usize,
        node_id: String,
        name: String,
        status: StepStatus,
        /// The attempt this event is about, from 1; 0 for a step that never
        /// started (skipped or cancelled before its turn).
        attempt: u8,
        /// When the attempt started, in milliseconds since the Unix epoch.
        started_at: Option<u64>,
        duration_ms: Option<u64>,
        exit_code: Option<i32>,
        /// `Some(false)`: it was already as wanted and nothing changed.
        changed: Option<bool>,
        failure_kind: Option<FailureKind>,
        detail: Option<String>,
        /// What the user can do about this failure, as a sentence.
        next_step: Option<String>,
        /// In a dry run, what the check of a step that ended found. A dry
        /// run reports a finished check as `Succeeded` whatever it found;
        /// `Failed` means the check itself failed (`failure_kind` says how).
        verdict: Option<DryVerdict>,
    },
    /// A line of output or a remark, already masked. `ordinal` and `node_id`
    /// are `None` for lines about the run as a whole (cleaning up).
    Log {
        ordinal: Option<usize>,
        node_id: Option<String>,
        text: String,
    },
    /// The run is over.
    Done { status: RunStatus, message: String },
}

/// What to do after a step failed for `kind`, or `None` when the message
/// already says it.
pub fn next_step(kind: FailureKind) -> Option<&'static str> {
    Some(match kind {
        FailureKind::Exit => {
            "Read the step's log to see why the script failed, fix the cause, then run again."
        }
        FailureKind::Timeout => {
            "Raise the node's time limit, or check that the host is not stuck or short of resources, then run again."
        }
        FailureKind::Lost => {
            "The step may still be running on the host. Check the host before you run it again."
        }
        FailureKind::Refused => {
            "The host could not be reached. Check that it is on and reachable, then run again."
        }
        FailureKind::Unsupported => {
            "This node does not support the host's system. Choose a host it supports."
        }
        FailureKind::Precondition => "Fix what the message names, then run again.",
        FailureKind::SudoAuth => {
            "The sudo password was not accepted. Run again and enter the password of the account Senvakara signs in with."
        }
        FailureKind::Cancelled | FailureKind::ConditionFalse => return None,
    })
}

impl From<RunEvent> for FlowEvent {
    fn from(event: RunEvent) -> Self {
        match event {
            RunEvent::Step {
                ordinal,
                name,
                status,
                detail,
                ..
            } => FlowEvent::Step {
                ordinal,
                name,
                status: status.as_str().into(),
                detail,
            },
            RunEvent::Log { text, .. } => FlowEvent::Log { text },
            RunEvent::Done { status, message } => FlowEvent::Done {
                status: status.as_str().into(),
                message,
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn step(status: StepStatus, detail: Option<&str>) -> RunEvent {
        RunEvent::Step {
            ordinal: 2,
            node_id: "db".into(),
            name: "PostgreSQL".into(),
            status,
            attempt: 1,
            started_at: Some(1),
            duration_ms: Some(5),
            exit_code: Some(3),
            changed: None,
            failure_kind: Some(FailureKind::Exit),
            detail: detail.map(String::from),
            next_step: Some("x".into()),
            verdict: None,
        }
    }

    #[test]
    fn the_old_flow_events_carry_the_same_strings_as_before() {
        let cases = [
            (StepStatus::Pending, "pending"),
            (StepStatus::Running, "running"),
            (StepStatus::Succeeded, "succeeded"),
            (StepStatus::Failed, "failed"),
            (StepStatus::Skipped, "skipped"),
            (StepStatus::Cancelled, "cancelled"),
        ];
        for (status, word) in cases {
            let flow: FlowEvent = step(status, Some("why")).into();
            let FlowEvent::Step {
                ordinal,
                name,
                status,
                detail,
            } = flow
            else {
                panic!("not a step");
            };
            assert_eq!((ordinal, name.as_str()), (2, "PostgreSQL"));
            assert_eq!(status, word);
            assert_eq!(detail.as_deref(), Some("why"));
        }
        let flow: FlowEvent = RunEvent::Log {
            ordinal: Some(2),
            node_id: Some("db".into()),
            text: "[PostgreSQL] ok".into(),
        }
        .into();
        assert!(matches!(flow, FlowEvent::Log { text } if text == "[PostgreSQL] ok"));
        for (status, word) in [
            (RunStatus::Succeeded, "succeeded"),
            (RunStatus::Failed, "failed"),
            (RunStatus::Cancelled, "cancelled"),
        ] {
            let flow: FlowEvent = RunEvent::Done {
                status,
                message: "1 step done".into(),
            }
            .into();
            assert!(
                matches!(&flow, FlowEvent::Done { status, message } if status == word && message == "1 step done"),
                "{flow:?}"
            );
        }
    }

    #[test]
    fn dry_verdicts_have_stable_names() {
        for verdict in [
            DryVerdict::WillChange,
            DryVerdict::UpToDate,
            DryVerdict::Unsupported,
            DryVerdict::Unknown,
        ] {
            let json = serde_json::to_string(&verdict).unwrap();
            assert_eq!(json, format!("\"{}\"", verdict.as_str()));
            assert_eq!(DryVerdict::parse(verdict.as_str()), Some(verdict));
            assert!(!verdict.label().is_empty());
        }
        assert_eq!(DryVerdict::parse("applied"), None);
    }

    #[test]
    fn every_failure_the_user_can_act_on_has_a_next_step() {
        for kind in [
            FailureKind::Exit,
            FailureKind::Timeout,
            FailureKind::Lost,
            FailureKind::Refused,
            FailureKind::Unsupported,
            FailureKind::Precondition,
            FailureKind::SudoAuth,
        ] {
            let text = next_step(kind).unwrap();
            assert!(text.ends_with('.'), "{kind:?}");
        }
        assert!(next_step(FailureKind::Lost)
            .unwrap()
            .contains("before you run it again"));
        assert_eq!(next_step(FailureKind::Cancelled), None);
    }
}
