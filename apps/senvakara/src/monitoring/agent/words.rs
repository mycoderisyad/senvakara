//! The words of a host's agent: its state, the rules it took over, the options of "Set up
//! monitoring" and the progress of an install, an update or a remove. Pure, so they are tested
//! without a window. Text that came from a host is plain text, cut.

use std::collections::BTreeMap;

use senvakara_app::monitoring::{AgentOptions, AgentState, AgentStatus};
use senvakara_app::{FlowEvent, RunEvent, RunStatus, StepStatus};

use super::super::wording::{count, plain, sentence, NAME_CAP};

/// The seconds between two samples the agent can be set to, in the order of the list.
pub(super) const INTERVALS: [u32; 6] = [5, 10, 15, 20, 30, 60];
/// The bounds of the agent's disk cap in MiB, as the backend checks them.
const CAP_MIN_MB: u32 = 16;
const CAP_MAX_MB: u32 = 65_536;
/// The most steps of one run that are remembered.
const STEPS_KEPT: usize = 64;
/// The longest message of a step or a run.
const DETAIL_CAP: usize = 600;
/// The most rules the desktop keeps that a host card names.
const RULES_NAMED: usize = 8;

/// What the dialog says is installed, before anything runs.
pub(super) const WHAT_IS_INSTALLED: &str =
    "Installs the Senvakara agent on this host: one static binary, checked against the hash \
     built into this app before it is installed, a system user without a shell, a systemd \
     unit, and its settings under /etc/senvakara. Nothing is downloaded on the host. The agent \
     keeps history, judges this host's alert rules while Senvakara is closed, and is reached \
     only through this host's SSH connection.";
/// What the dialog says about root.
pub(super) const NEEDS_ROOT: &str =
    "This needs root on the host once. The sudo password is asked for this run, as for any \
     workflow run, and is never written to disk.";
/// What a remove leaves behind, said before it is confirmed.
pub(super) const REMOVE_KEEPS_DATA: &str =
    "The agent, its unit and its user are removed from the host. What it recorded stays on \
     the host; the run's last line says where. This host is read agentless again, and its \
     charts go back to the last 60 minutes.";

/// One sentence per option of the dialog, in the order they are shown.
pub(super) const INTERVAL_HELP: &str =
    "How often the agent samples the host. Shorter shows more detail and stores more.";
pub(super) const CAP_HELP: &str =
    "The most disk space the agent's store may take, 16 to 65536 MiB. The oldest history goes \
     first when it is reached.";
pub(super) const DOCKER_HELP: &str =
    "A read-only gate to Docker so containers show their names, state and logs without the \
     agent joining the docker group. Off, containers show as ids with resource use only.";
pub(super) const SESSION_HELP: &str =
    "Adds the account Senvakara signs in with to the agent's group, so the agent's socket can \
     be opened through SSH. Off, only root can reach the agent.";
pub(super) const DOWNGRADE_HELP: &str =
    "Installs this app's agent version even when the host has a newer one.";

/// The shape and the word of an agent, from what the backend last said. `checking` is true
/// while its state is being asked.
pub(super) fn state_word(status: Option<&AgentStatus>, checking: bool) -> (&'static str, String) {
    let version = |status: &AgentStatus| {
        status
            .version
            .as_deref()
            .map(|version| format!(" {}", plain(version, 40)))
            .unwrap_or_default()
    };
    match status {
        None if checking => ("busy", "Checking".to_string()),
        None => ("idle", "Not checked".to_string()),
        Some(status) => match status.state {
            AgentState::NotInstalled => ("idle", "Not installed".to_string()),
            AgentState::Installed => ("live", format!("Installed{}", version(status))),
            AgentState::Outdated => ("attention", format!("Outdated{}", version(status))),
            AgentState::Unreachable => ("attention", "Unreachable".to_string()),
        },
    }
}

/// What the button that opens the dialog says for an agent in this state.
pub(super) fn setup_label(state: Option<AgentState>) -> &'static str {
    match state {
        Some(AgentState::Outdated) => "Update agent",
        Some(AgentState::Installed) => "Change agent settings",
        _ => "Set up monitoring",
    }
}

/// The dialog's title and the word on its button.
pub(super) fn setup_titles(state: Option<AgentState>, host: &str) -> (String, &'static str) {
    match state {
        Some(AgentState::Outdated) => (format!("Update the agent on {host}"), "Update"),
        Some(AgentState::Installed) => (format!("Agent settings on {host}"), "Install again"),
        _ => (format!("Set up monitoring on {host}"), "Install"),
    }
}

/// How many rules the host's agent judges; empty when it judges none.
pub(super) fn rules_line(status: &AgentStatus) -> String {
    if status.rules_on_host == 0 {
        return String::new();
    }
    let verb = if status.rules_on_host == 1 {
        "is"
    } else {
        "are"
    };
    format!(
        "{} {verb} judged on this host, also while Senvakara is closed.",
        count(status.rules_on_host, "rule", "rules")
    )
}

/// The rules the agent took but cannot feed, by name; `name_of` gives the name of a rule id,
/// or `None` when the rule is not known any more. The desktop keeps judging these.
pub(super) fn unsupported_names(
    status: &AgentStatus,
    name_of: impl Fn(&str) -> Option<String>,
) -> Vec<String> {
    let mut names: Vec<String> = status
        .rules_unsupported
        .iter()
        .take(RULES_NAMED)
        .map(|id| plain(&name_of(id).unwrap_or_else(|| id.clone()), NAME_CAP))
        .collect();
    let rest = status.rules_unsupported.len().saturating_sub(RULES_NAMED);
    if rest > 0 {
        names.push(format!("and {rest} more"));
    }
    names
}

/// What is wrong with the options as typed, as a sentence, or the options to install with.
pub(super) fn options_of(
    interval_index: i32,
    cap_text: &str,
    docker_gate: bool,
    add_session_user: bool,
    force_downgrade: bool,
) -> Result<AgentOptions, String> {
    let sample_interval_secs = usize::try_from(interval_index)
        .ok()
        .and_then(|index| INTERVALS.get(index).copied())
        .ok_or("Pick how often the agent samples the host.")?;
    let cap = cap_text.trim();
    let range =
        format!("Type the store cap as a whole number of MiB from {CAP_MIN_MB} to {CAP_MAX_MB}.");
    let store_cap_mb: u32 = cap.parse().map_err(|_| range.clone())?;
    if !(CAP_MIN_MB..=CAP_MAX_MB).contains(&store_cap_mb) {
        return Err(range);
    }
    Ok(AgentOptions {
        sample_interval_secs,
        store_cap_mb,
        docker_gate,
        add_session_user,
        force_downgrade,
    })
}

/// The place of `secs` in [`INTERVALS`]; the default's place for a value outside it.
pub(super) fn interval_index(secs: u32) -> i32 {
    let default = AgentOptions::default().sample_interval_secs;
    INTERVALS
        .iter()
        .position(|choice| *choice == secs)
        .or_else(|| INTERVALS.iter().position(|choice| *choice == default))
        .unwrap_or(0) as i32
}

/// The words of the interval list.
pub(super) fn interval_labels() -> Vec<String> {
    INTERVALS.iter().map(|secs| format!("{secs} s")).collect()
}

/// What a run does to the agent, or to the hub roles of a host's agent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Work {
    Install,
    Update,
    Remove,
    /// Set the hub roles up or change their settings (`monitoring.hub`).
    HubSetup,
    /// Turn the hub roles off; the hub's data stays on the host.
    HubRemove,
}

impl Work {
    /// The work a click on the dialog's button starts for an agent in `state`.
    pub(super) fn for_state(state: Option<AgentState>) -> Work {
        match state {
            Some(AgentState::Outdated) => Work::Update,
            _ => Work::Install,
        }
    }

    fn doing(self) -> &'static str {
        match self {
            Work::Install => "Installing",
            Work::Update => "Updating",
            Work::Remove => "Removing",
            Work::HubSetup => "Setting up the hub",
            Work::HubRemove => "Removing the hub",
        }
    }

    fn done(self) -> &'static str {
        match self {
            Work::Install => "Installed",
            Work::Update => "Updated",
            Work::Remove => "Removed",
            Work::HubSetup => "The hub is set up",
            Work::HubRemove => "The hub is removed",
        }
    }

    fn noun(self) -> &'static str {
        match self {
            Work::Install => "The install",
            Work::Update => "The update",
            Work::Remove => "The remove",
            Work::HubSetup => "The hub setup",
            Work::HubRemove => "The hub remove",
        }
    }
}

/// How a step stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum StepState {
    Waiting,
    Running,
    Done,
    Failed,
    Skipped,
}

/// One event of a run, from either form the backend reports it in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Event {
    Step {
        ordinal: usize,
        name: String,
        state: StepState,
        /// What the step said when it failed, and what to do about it.
        detail: Option<String>,
        next_step: Option<String>,
    },
    Done {
        succeeded: bool,
        cancelled: bool,
        message: String,
    },
}

impl Event {
    /// An event of an install or an update; a log line is not kept.
    pub(super) fn of_run(event: RunEvent) -> Option<Event> {
        match event {
            RunEvent::Step {
                ordinal,
                name,
                status,
                detail,
                next_step,
                ..
            } => Some(Event::Step {
                ordinal,
                name,
                state: match status {
                    StepStatus::Pending => StepState::Waiting,
                    StepStatus::Running => StepState::Running,
                    StepStatus::Succeeded => StepState::Done,
                    StepStatus::Failed => StepState::Failed,
                    StepStatus::Skipped | StepStatus::Cancelled => StepState::Skipped,
                },
                detail,
                next_step,
            }),
            RunEvent::Log { .. } => None,
            RunEvent::Done { status, message } => Some(Event::Done {
                succeeded: status == RunStatus::Succeeded,
                cancelled: status == RunStatus::Cancelled,
                message,
            }),
        }
    }

    /// An event of a remove, which reports in the older form.
    pub(super) fn of_flow(event: FlowEvent) -> Option<Event> {
        match event {
            FlowEvent::Step {
                ordinal,
                name,
                status,
                detail,
            } => Some(Event::Step {
                ordinal,
                name,
                state: match status.as_str() {
                    "pending" => StepState::Waiting,
                    "running" => StepState::Running,
                    "succeeded" => StepState::Done,
                    "failed" => StepState::Failed,
                    _ => StepState::Skipped,
                },
                detail,
                next_step: None,
            }),
            FlowEvent::Log { .. } => None,
            FlowEvent::Done { status, message } => Some(Event::Done {
                succeeded: status == RunStatus::Succeeded.as_str(),
                cancelled: status == RunStatus::Cancelled.as_str(),
                message,
            }),
        }
    }
}

/// How a run ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Ended {
    pub(super) succeeded: bool,
    pub(super) cancelled: bool,
    pub(super) message: String,
}

/// A run on one host as its events left it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Progress {
    pub(super) work: Work,
    /// The backend's id of the run, once it started; Cancel needs it.
    pub(super) run_id: Option<String>,
    steps: BTreeMap<usize, (String, StepState)>,
    /// The step that failed: its name, what it said and what to do.
    failure: Option<(String, String)>,
    pub(super) ended: Option<Ended>,
}

impl Progress {
    pub(super) fn new(work: Work) -> Progress {
        Progress {
            work,
            run_id: None,
            steps: BTreeMap::new(),
            failure: None,
            ended: None,
        }
    }

    /// A run that never started: the backend refused it with `why`.
    pub(super) fn refused(work: Work, why: &str) -> Progress {
        Progress {
            ended: Some(Ended {
                succeeded: false,
                cancelled: false,
                message: sentence(why),
            }),
            ..Progress::new(work)
        }
    }

    pub(super) fn running(&self) -> bool {
        self.ended.is_none()
    }

    /// Take in one event of the run.
    pub(super) fn apply(&mut self, event: Event) {
        match event {
            Event::Step {
                ordinal,
                name,
                state,
                detail,
                next_step,
            } => {
                let name = plain(&name, NAME_CAP);
                if state == StepState::Failed {
                    let mut said = detail.as_deref().map(sentence).unwrap_or_default();
                    if let Some(next) = next_step {
                        if !said.is_empty() {
                            said.push(' ');
                        }
                        said.push_str(&sentence(&next));
                    }
                    self.failure = Some((name.clone(), plain(&said, DETAIL_CAP)));
                }
                if self.steps.len() < STEPS_KEPT || self.steps.contains_key(&ordinal) {
                    self.steps.insert(ordinal, (name, state));
                }
            }
            Event::Done {
                succeeded,
                cancelled,
                message,
            } => {
                self.ended = Some(Ended {
                    succeeded,
                    cancelled,
                    message: plain(&sentence(&message), DETAIL_CAP),
                });
            }
        }
    }

    /// The shape of the run for a `StatusMark`.
    pub(super) fn tone(&self) -> &'static str {
        match &self.ended {
            None => "busy",
            Some(ended) if ended.succeeded => "live",
            Some(ended) if ended.cancelled => "idle",
            Some(_) => "attention",
        }
    }

    /// "Installing: step 2 of 5, Start the agent", "Installed", "The install failed at Start
    /// the agent".
    pub(super) fn title(&self) -> String {
        let work = self.work;
        match &self.ended {
            None => {
                let running = self
                    .steps
                    .iter()
                    .find(|(_, (_, state))| *state == StepState::Running);
                match running {
                    Some((ordinal, (name, _))) => format!(
                        "{}: step {} of {}, {name}",
                        work.doing(),
                        self.steps.keys().filter(|key| *key <= ordinal).count(),
                        self.steps.len()
                    ),
                    None if self.steps.is_empty() => format!("{}: starting", work.doing()),
                    None => format!("{}: between steps", work.doing()),
                }
            }
            Some(ended) if ended.succeeded => work.done().to_string(),
            Some(ended) if ended.cancelled => format!("{} was cancelled", work.noun()),
            Some(_) => match &self.failure {
                Some((name, _)) => format!("{} failed at {name}", work.noun()),
                None => format!("{} failed", work.noun()),
            },
        }
    }

    /// What the failing step said and what to do, or how the run ended.
    pub(super) fn detail(&self) -> String {
        let Some(ended) = &self.ended else {
            return String::new();
        };
        match (&self.failure, ended.succeeded) {
            (Some((_, said)), false) if !said.is_empty() => said.clone(),
            _ => ended.message.clone(),
        }
    }
}

#[cfg(test)]
mod tests;
