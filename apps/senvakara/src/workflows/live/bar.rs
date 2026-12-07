//! The run bar under the canvas (WF-PROD-22): the mode, the state as a word and a shape, how
//! many steps are done, and which buttons it offers. Pure: worded from a [`RunLive`].

use super::{Counts, Ended, Phase, RunLive};
use crate::run::duration_text;
use crate::workflows::scope::Mode;

/// What the run bar shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bar {
    /// "Run" | "Check only" | "Node" | "From here" | "Frame" | "Selection" | "Partial check" |
    /// "Retry" | "Action · Stop"
    pub mode: String,
    /// "live" | "idle" | "busy" | "attention"
    pub tone: &'static str,
    /// "Running" | "Done in 4.2 s" | "Failed" | "Outdated check" ...
    pub state: String,
    /// "3 of 5 steps" | "3 of 5 steps, 1 failed"
    pub count: String,
    /// A dry run's findings ("3 would change · 5 up to date · 1 unsupported"), or why the run
    /// did not start.
    pub summary: String,
    /// The run is going: Cancel is shown.
    pub active: bool,
    /// Cancel was pressed and the engine has not confirmed the end: "Cancelling…".
    pub cancelling: bool,
    /// The run failed and has an id: "Retry failed".
    pub retry: bool,
    /// A dry run of the whole workflow found changes and the graph is as it checked: "Run
    /// changes".
    pub run_changes: bool,
}

/// "3 would change · 5 up to date · 1 unsupported", with unknown and failed checks when there
/// are any.
pub fn dry_summary(counts: &Counts) -> String {
    let mut parts = vec![
        format!("{} would change", counts.will_change),
        format!("{} up to date", counts.up_to_date),
    ];
    for (n, words) in [
        (counts.unsupported, "unsupported"),
        (counts.unknown, "unknown"),
        (counts.failed, "could not be checked"),
    ] {
        if n > 0 {
            parts.push(format!("{n} {words}"));
        }
    }
    parts.join(" · ")
}

/// The bar for `live`; `outdated` when the graph changed since a dry run.
pub fn bar(live: &RunLive, outdated: bool) -> Bar {
    let counts = live.counts();
    let dry = live.mode.dry();
    let steps = if counts.total == 1 { "step" } else { "steps" };
    let mut count = format!("{} of {} {steps}", counts.ended, counts.total);
    if counts.failed > 0 && !dry {
        count.push_str(&format!(", {} failed", counts.failed));
    }
    let took = live
        .duration_ms()
        .map(|ms| format!(" in {}", duration_text(ms)))
        .unwrap_or_default();
    let (tone, state) = match live.phase {
        Phase::Starting => ("busy", "Starting".to_string()),
        Phase::Running => ("busy", "Running".into()),
        Phase::Cancelling => ("busy", "Cancelling".into()),
        Phase::Ended(_) if dry && outdated => ("idle", "Outdated check".into()),
        Phase::Ended(Ended::Succeeded) if dry => ("live", format!("Checked{took}")),
        Phase::Ended(Ended::Failed) if dry => ("attention", format!("Checked{took}")),
        Phase::Ended(Ended::Succeeded) => ("live", format!("Done{took}")),
        Phase::Ended(Ended::Failed) => ("attention", "Failed".into()),
        Phase::Ended(Ended::Cancelled) => ("idle", "Cancelled".into()),
        Phase::Ended(Ended::Refused) => ("attention", "Did not start".into()),
    };
    let ended_dry = dry && matches!(live.phase, Phase::Ended(Ended::Succeeded | Ended::Failed));
    let summary = if ended_dry {
        dry_summary(&counts)
    } else if live.phase == Phase::Ended(Ended::Refused) {
        live.message.clone()
    } else {
        String::new()
    };
    Bar {
        mode: live.mode.label(),
        tone,
        state,
        count,
        summary,
        active: live.active(),
        cancelling: live.phase == Phase::Cancelling,
        // Retry failed runs the node's apply again; a failed node action is asked for again.
        retry: !dry
            && !matches!(live.mode, Mode::Action(_))
            && live.phase == Phase::Ended(Ended::Failed)
            && counts.failed > 0
            && live.run_id.is_some(),
        // "Run changes" runs the whole workflow: offered only after the whole of it was checked.
        run_changes: ended_dry && live.mode == Mode::Check && counts.will_change > 0 && !outdated,
    }
}
