//! How a workflow step is worded (WF-PROD-22), shared by the run tab and the cards on the
//! canvas: the state word, the attempt, when it started or how long it took, why it failed and
//! why it was skipped. Times are shown as a clock time and a duration, refreshed only when an
//! event arrives, never by a ticking timer.

use senvakara_app::workflow::FailureKind;
use senvakara_app::DryVerdict;

/// One step as the engine reported it or as it was recorded; the status uses the stored names
/// (`pending`, `running`, `succeeded`, `failed`, `skipped`, `cancelled`).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct StepFacts<'a> {
    pub status: &'a str,
    /// The attempt, from 1; 0 for a step that never started.
    pub attempt: u32,
    /// When the attempt started, in milliseconds since the Unix epoch.
    pub started_at: Option<u64>,
    pub duration_ms: Option<u64>,
    pub exit_code: Option<i64>,
    /// `Some(false)`: it was already as wanted and nothing changed.
    pub changed: Option<bool>,
    pub failure: Option<FailureKind>,
    pub verdict: Option<DryVerdict>,
    pub detail: Option<&'a str>,
    /// The step belongs to a dry run: it only checked.
    pub dry: bool,
}

/// Why a step was skipped, read from the sentence the engine gives for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Skip {
    EarlierFailed,
    BranchNotTaken,
    /// The run mode left it out (a node run, a run from a node, a retry).
    NotSelected,
    /// Anything else, said as the engine said it.
    Other,
}

impl Skip {
    /// The skip behind `detail`. The engine's sentences are matched exactly, because it does not
    /// report the reason as a value.
    pub fn of(detail: Option<&str>) -> Skip {
        match detail.map(str::trim) {
            Some("an earlier step it waits for failed") => Skip::EarlierFailed,
            Some("its connection runs it only on another outcome of the earlier step") => {
                Skip::BranchNotTaken
            }
            Some("not part of this run") => Skip::NotSelected,
            _ => Skip::Other,
        }
    }
}

/// Why a step was skipped, in a few words.
pub fn skip_words(detail: Option<&str>) -> String {
    match Skip::of(detail) {
        Skip::EarlierFailed => "an earlier step failed".into(),
        Skip::BranchNotTaken => "branch not taken".into(),
        Skip::NotSelected => "not selected".into(),
        Skip::Other => match detail.map(str::trim).filter(|d| !d.is_empty()) {
            Some(detail) => detail.to_string(),
            None => "not run".into(),
        },
    }
}

/// How a step failed, in a few words: "timed out", "exit 3", "sudo not accepted".
pub fn failure_word(kind: FailureKind, exit_code: Option<i64>) -> String {
    match kind {
        FailureKind::Exit => match exit_code {
            Some(code) => format!("exit {code}"),
            None => "the script failed".into(),
        },
        FailureKind::Timeout => "timed out".into(),
        FailureKind::Lost => "connection lost".into(),
        FailureKind::Cancelled => "cancelled".into(),
        FailureKind::Refused => "refused".into(),
        FailureKind::Unsupported => "not supported on this system".into(),
        FailureKind::Precondition => "stopped by a check".into(),
        FailureKind::ConditionFalse => "condition not met".into(),
        FailureKind::SudoAuth => "sudo not accepted".into(),
    }
}

/// "0.4 s", "4.2 s", "2 min 5 s", "1 h 3 min".
pub fn duration_text(ms: u64) -> String {
    let seconds = ms / 1000;
    if seconds < 60 {
        let tenths = (ms + 50) / 100;
        return format!("{}.{} s", tenths / 10, tenths % 10);
    }
    if seconds < 3600 {
        return format!("{} min {} s", seconds / 60, seconds % 60);
    }
    format!("{} h {} min", seconds / 3600, seconds % 3600 / 60)
}

/// "14:05:12" in local time, from milliseconds since the Unix epoch.
pub fn clock_text(ms: u64) -> String {
    let Some(time) = i64::try_from(ms)
        .ok()
        .and_then(chrono::DateTime::<chrono::Utc>::from_timestamp_millis)
    else {
        return String::new();
    };
    time.with_timezone(&chrono::Local)
        .format("%H:%M:%S")
        .to_string()
}

/// (tone, word) of what a dry run found.
pub fn verdict_word(verdict: DryVerdict) -> (&'static str, &'static str) {
    let tone = match verdict {
        DryVerdict::WillChange | DryVerdict::Unsupported => "attention",
        DryVerdict::UpToDate => "live",
        DryVerdict::Unknown => "idle",
    };
    (tone, verdict.label())
}

fn joined(parts: &[String]) -> String {
    parts
        .iter()
        .filter(|p| !p.is_empty())
        .cloned()
        .collect::<Vec<_>>()
        .join(" · ")
}

/// The one line a card shows for its step (tone, words): "Running · attempt 2 · since
/// 14:05:12", "Done in 4.2 s", "Failed · timed out", "Skipped · an earlier step failed".
pub fn card_word(f: &StepFacts) -> (&'static str, String) {
    match f.status {
        "pending" => ("idle", "Waiting".into()),
        "running" => {
            let attempt = if f.attempt > 1 {
                format!("attempt {}", f.attempt)
            } else {
                String::new()
            };
            let since = f
                .started_at
                .map(|ms| format!("since {}", clock_text(ms)))
                .unwrap_or_default();
            ("busy", joined(&["Running".into(), attempt, since]))
        }
        "succeeded" => match f.verdict {
            Some(verdict) => {
                let (tone, word) = verdict_word(verdict);
                (tone, word.into())
            }
            None if f.changed == Some(false) => ("live", "Done · already up to date".into()),
            None => match f.duration_ms {
                Some(ms) => ("live", format!("Done in {}", duration_text(ms))),
                None => ("live", "Done".into()),
            },
        },
        "failed" => {
            let lead = if f.dry { "Check failed" } else { "Failed" };
            let why = f
                .failure
                .map(|k| failure_word(k, f.exit_code))
                .unwrap_or_default();
            ("attention", joined(&[lead.into(), why]))
        }
        "skipped" => ("idle", format!("Skipped · {}", skip_words(f.detail))),
        "cancelled" => ("idle", "Cancelled".into()),
        _ => ("idle", "Unknown".into()),
    }
}

/// The run tab's words for a step: the state word next to its shape ("Done", "Will change",
/// "Check failed") and the facts after it ("attempt 2 · 4.2 s · timed out").
pub fn tab_words(f: &StepFacts) -> (String, String) {
    let word = match (f.status, f.verdict) {
        ("succeeded", Some(verdict)) => verdict.label(),
        ("failed", _) if f.dry => "Check failed",
        (status, _) => crate::run::state_word(status),
    };
    let mut extra = Vec::new();
    if f.attempt > 1 {
        extra.push(format!("attempt {}", f.attempt));
    }
    match f.status {
        "running" => {
            if let Some(ms) = f.started_at {
                extra.push(format!("since {}", clock_text(ms)));
            }
        }
        "skipped" => extra.push(skip_words(f.detail)),
        _ => {
            if let Some(ms) = f.duration_ms {
                extra.push(duration_text(ms));
            }
        }
    }
    if f.status == "failed" {
        if let Some(kind) = f.failure {
            extra.push(failure_word(kind, f.exit_code));
        }
    }
    if f.status == "succeeded" && f.changed == Some(false) {
        extra.push("already up to date".into());
    }
    (word.to_string(), joined(&extra))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn facts(status: &str) -> StepFacts<'_> {
        StepFacts {
            status,
            attempt: 1,
            ..StepFacts::default()
        }
    }

    #[test]
    fn every_failure_kind_has_a_few_words() {
        let all = [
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
        for kind in all {
            let word = failure_word(kind, None);
            assert!(!word.is_empty() && word.len() < 32, "{kind:?}: {word}");
        }
        assert_eq!(failure_word(FailureKind::Exit, Some(3)), "exit 3");
        assert_eq!(failure_word(FailureKind::Timeout, Some(124)), "timed out");
        assert_eq!(
            failure_word(FailureKind::SudoAuth, None),
            "sudo not accepted"
        );
        assert_eq!(failure_word(FailureKind::Lost, None), "connection lost");
    }

    #[test]
    fn the_engines_skip_sentences_become_short_reasons() {
        let earlier = Some("an earlier step it waits for failed");
        assert_eq!(Skip::of(earlier), Skip::EarlierFailed);
        assert_eq!(skip_words(earlier), "an earlier step failed");
        let branch = Some("its connection runs it only on another outcome of the earlier step");
        assert_eq!(skip_words(branch), "branch not taken");
        assert_eq!(Skip::of(Some("not part of this run")), Skip::NotSelected);
        assert_eq!(skip_words(Some("not part of this run")), "not selected");
        // Something the engine may say later is shown as it is, and nothing at all as "not run".
        assert_eq!(
            skip_words(Some("the host was removed")),
            "the host was removed"
        );
        assert_eq!(skip_words(None), "not run");
        assert_eq!(Skip::of(None), Skip::Other);
    }

    #[test]
    fn durations_read_in_seconds_minutes_or_hours() {
        assert_eq!(duration_text(0), "0.0 s");
        assert_eq!(duration_text(4_180), "4.2 s");
        assert_eq!(duration_text(59_940), "59.9 s");
        assert_eq!(duration_text(125_000), "2 min 5 s");
        assert_eq!(duration_text(3_780_000), "1 h 3 min");
    }

    #[test]
    fn a_clock_time_has_hours_minutes_and_seconds() {
        let text = clock_text(1_764_770_712_000);
        assert_eq!(text.len(), 8, "{text}");
        assert_eq!(text.matches(':').count(), 2);
        assert_eq!(clock_text(u64::MAX), "");
    }

    #[test]
    fn a_card_says_the_state_with_its_attempt_time_or_reason() {
        assert_eq!(card_word(&facts("pending")), ("idle", "Waiting".into()));
        let first = StepFacts {
            started_at: Some(1_764_770_712_000),
            ..facts("running")
        };
        let (tone, text) = card_word(&first);
        assert_eq!(tone, "busy");
        assert!(text.starts_with("Running · since "), "{text}");
        let second = StepFacts {
            attempt: 2,
            ..first
        };
        assert!(card_word(&second)
            .1
            .starts_with("Running · attempt 2 · since "));
        let done = StepFacts {
            duration_ms: Some(4_200),
            ..facts("succeeded")
        };
        assert_eq!(card_word(&done), ("live", "Done in 4.2 s".into()));
        let same = StepFacts {
            changed: Some(false),
            ..done
        };
        assert_eq!(card_word(&same).1, "Done · already up to date");
        let failed = StepFacts {
            failure: Some(FailureKind::Exit),
            exit_code: Some(3),
            ..facts("failed")
        };
        assert_eq!(card_word(&failed), ("attention", "Failed · exit 3".into()));
        let skipped = StepFacts {
            detail: Some("an earlier step it waits for failed"),
            ..facts("skipped")
        };
        assert_eq!(card_word(&skipped).1, "Skipped · an earlier step failed");
        assert_eq!(card_word(&facts("cancelled")), ("idle", "Cancelled".into()));
    }

    #[test]
    fn a_dry_run_says_what_it_found_instead_of_done() {
        let found = StepFacts {
            verdict: Some(DryVerdict::WillChange),
            dry: true,
            duration_ms: Some(900),
            ..facts("succeeded")
        };
        assert_eq!(card_word(&found), ("attention", "Will change".into()));
        assert_eq!(tab_words(&found), ("Will change".into(), "0.9 s".into()));
        let fine = StepFacts {
            verdict: Some(DryVerdict::UpToDate),
            ..found
        };
        assert_eq!(card_word(&fine).0, "live");
        let broken = StepFacts {
            failure: Some(FailureKind::Lost),
            dry: true,
            ..facts("failed")
        };
        assert_eq!(card_word(&broken).1, "Check failed · connection lost");
        assert_eq!(tab_words(&broken).0, "Check failed");
    }

    #[test]
    fn the_run_tab_lists_attempt_duration_and_failure_kind() {
        let failed = StepFacts {
            attempt: 3,
            duration_ms: Some(61_000),
            failure: Some(FailureKind::Timeout),
            ..facts("failed")
        };
        assert_eq!(
            tab_words(&failed),
            ("Failed".into(), "attempt 3 · 1 min 1 s · timed out".into())
        );
        let skipped = StepFacts {
            attempt: 0,
            detail: Some("not part of this run"),
            ..facts("skipped")
        };
        assert_eq!(
            tab_words(&skipped),
            ("Skipped".into(), "not selected".into())
        );
        // A step that never started has no attempt or time to show.
        let never = StepFacts {
            attempt: 0,
            ..facts("cancelled")
        };
        assert_eq!(tab_words(&never), ("Cancelled".into(), String::new()));
    }
}
