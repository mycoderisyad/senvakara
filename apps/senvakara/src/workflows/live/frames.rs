//! What a frame says of the run (WF-PROD-22): the steps it holds, folded into one short status
//! ("3/5 done", "Running 2/5", "1 failed", "Up to date") with a tone the canvas draws as a shape
//! next to the words. Pure: worded like the cards and the run bar.

use senvakara_app::{DryVerdict, StepStatus};

/// How the run left one step the frame holds, as its card shows it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Member {
    Waiting,
    Running,
    Done,
    Failed,
    Skipped,
    Cancelled,
    /// A check's verdict.
    Verdict(DryVerdict),
    /// A check whose graph changed since.
    Outdated,
}

impl Member {
    /// The member for a step with `status`; `outdated` is a check whose graph changed since.
    pub fn of(status: StepStatus, verdict: Option<DryVerdict>, outdated: bool) -> Self {
        let ended = !matches!(status, StepStatus::Pending | StepStatus::Running);
        match status {
            _ if outdated && ended => Self::Outdated,
            StepStatus::Pending => Self::Waiting,
            StepStatus::Running => Self::Running,
            StepStatus::Succeeded => verdict.map_or(Self::Done, Self::Verdict),
            StepStatus::Failed => Self::Failed,
            StepStatus::Skipped => Self::Skipped,
            StepStatus::Cancelled => Self::Cancelled,
        }
    }
}

/// A frame's run status: its words and tone ("live" | "idle" | "busy" | "attention", the tones
/// the cards use).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FrameStatus {
    pub text: String,
    pub tone: &'static str,
}

/// The status of a frame holding `members`, or `None` when none of its nodes is in the run.
/// `dry` is a check, whose verdicts are worded as the cards word them.
pub fn frame_status(members: &[Member], dry: bool) -> Option<FrameStatus> {
    let total = members.len();
    if total == 0 {
        return None;
    }
    let count = |f: fn(&Member) -> bool| members.iter().filter(|m| f(m)).count();
    let waiting = count(|m| *m == Member::Waiting);
    let running = count(|m| *m == Member::Running);
    let failed = count(|m| *m == Member::Failed);
    let skipped = count(|m| *m == Member::Skipped);
    let cancelled = count(|m| *m == Member::Cancelled);
    let outdated = count(|m| *m == Member::Outdated);
    let attention = count(|m| {
        matches!(
            m,
            Member::Verdict(DryVerdict::WillChange | DryVerdict::Unsupported)
        )
    });
    let ended = total - waiting - running;
    let made = |tone, text: String| Some(FrameStatus { text, tone });
    if running > 0 || (waiting > 0 && ended > 0) {
        let mut text = format!("Running {ended}/{total}");
        if failed > 0 {
            text.push_str(&format!(", {failed} failed"));
        }
        return made("busy", text);
    }
    if waiting > 0 {
        return made("idle", "Waiting".into());
    }
    if outdated > 0 {
        return made("idle", "Outdated check".into());
    }
    if failed > 0 {
        let text = match (dry, failed) {
            (false, _) => format!("{failed} failed"),
            (true, 1) => "1 check failed".into(),
            (true, n) => format!("{n} checks failed"),
        };
        return made("attention", text);
    }
    if dry && members.iter().all(|m| matches!(m, Member::Verdict(_))) {
        return Some(verdicts(members, attention));
    }
    let done = total - skipped - cancelled;
    if cancelled > 0 {
        return made("idle", format!("Cancelled · {done}/{total} done"));
    }
    if skipped > 0 {
        return made("idle", format!("{done}/{total} done · {skipped} skipped"));
    }
    made("live", format!("{done}/{total} done"))
}

/// A finished check: "Up to date" when every step is, else what would change and what cannot be
/// told.
fn verdicts(members: &[Member], attention: usize) -> FrameStatus {
    let of = |v: DryVerdict| members.iter().filter(|m| **m == Member::Verdict(v)).count();
    if of(DryVerdict::UpToDate) == members.len() {
        return FrameStatus {
            text: "Up to date".into(),
            tone: "live",
        };
    }
    let mut parts = Vec::new();
    for (n, words) in [
        (of(DryVerdict::WillChange), "will change"),
        (of(DryVerdict::Unsupported), "unsupported"),
        (of(DryVerdict::Unknown), "unknown"),
    ] {
        if n > 0 {
            parts.push(format!("{n} {words}"));
        }
    }
    FrameStatus {
        text: parts.join(" · "),
        tone: if attention > 0 { "attention" } else { "idle" },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Member::*;

    fn say(members: &[Member], dry: bool) -> Option<(&'static str, String)> {
        frame_status(members, dry).map(|s| (s.tone, s.text))
    }

    #[test]
    fn a_frame_with_no_step_in_the_run_says_nothing() {
        assert_eq!(say(&[], false), None);
    }

    #[test]
    fn a_run_in_progress_counts_the_steps_that_ended() {
        let members = [Done, Done, Running, Waiting, Waiting];
        assert_eq!(say(&members, false), Some(("busy", "Running 2/5".into())));
        let members = [Done, Waiting, Waiting];
        assert_eq!(say(&members, false), Some(("busy", "Running 1/3".into())));
    }

    #[test]
    fn steps_that_have_not_started_wait() {
        assert_eq!(
            say(&[Waiting, Waiting], false),
            Some(("idle", "Waiting".into()))
        );
    }

    #[test]
    fn a_failure_shows_while_the_rest_still_runs_and_after_it() {
        let members = [Failed, Running, Done];
        assert_eq!(
            say(&members, false),
            Some(("busy", "Running 2/3, 1 failed".into()))
        );
        let members = [Done, Failed, Skipped];
        assert_eq!(say(&members, false), Some(("attention", "1 failed".into())));
    }

    #[test]
    fn a_finished_run_says_how_many_steps_are_done() {
        assert_eq!(
            say(&[Done, Done, Done], false),
            Some(("live", "3/3 done".into()))
        );
        assert_eq!(
            say(&[Done, Done, Skipped], false),
            Some(("idle", "2/3 done · 1 skipped".into()))
        );
        assert_eq!(
            say(&[Done, Cancelled, Cancelled], false),
            Some(("idle", "Cancelled · 1/3 done".into()))
        );
    }

    #[test]
    fn a_check_with_nothing_to_change_is_up_to_date() {
        let up = Verdict(DryVerdict::UpToDate);
        assert_eq!(say(&[up, up], true), Some(("live", "Up to date".into())));
    }

    #[test]
    fn a_check_names_what_would_change_and_what_it_could_not_tell() {
        let members = [
            Verdict(DryVerdict::WillChange),
            Verdict(DryVerdict::WillChange),
            Verdict(DryVerdict::UpToDate),
            Verdict(DryVerdict::Unknown),
        ];
        assert_eq!(
            say(&members, true),
            Some(("attention", "2 will change · 1 unknown".into()))
        );
        let unknown = [Verdict(DryVerdict::Unknown), Verdict(DryVerdict::UpToDate)];
        assert_eq!(say(&unknown, true), Some(("idle", "1 unknown".into())));
    }

    #[test]
    fn a_failed_check_is_worded_as_a_check() {
        assert_eq!(
            say(&[Failed, Verdict(DryVerdict::UpToDate)], true),
            Some(("attention", "1 check failed".into()))
        );
        assert_eq!(
            say(&[Failed, Failed], true),
            Some(("attention", "2 checks failed".into()))
        );
    }

    #[test]
    fn a_check_of_an_older_graph_is_outdated() {
        let members = [Outdated, Verdict(DryVerdict::UpToDate)];
        assert_eq!(say(&members, true), Some(("idle", "Outdated check".into())));
        assert_eq!(
            Member::of(StepStatus::Succeeded, Some(DryVerdict::UpToDate), true),
            Outdated
        );
        assert_eq!(Member::of(StepStatus::Running, None, true), Running);
    }

    #[test]
    fn a_step_status_maps_to_its_member() {
        assert_eq!(Member::of(StepStatus::Pending, None, false), Waiting);
        assert_eq!(Member::of(StepStatus::Succeeded, None, false), Done);
        assert_eq!(Member::of(StepStatus::Failed, None, false), Failed);
        assert_eq!(Member::of(StepStatus::Skipped, None, false), Skipped);
        assert_eq!(Member::of(StepStatus::Cancelled, None, false), Cancelled);
    }
}
