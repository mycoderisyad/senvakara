//! The sources of the Logs tab: what each one is doing and, when it cannot be read, why.

use senvakara_app::monitoring::{Cut, LogSourceView, ResumeFrom, SourceOutcome, TailState};

use crate::MonLogSource;

use super::super::wording::{bytes, count, plain, sentence, NAME_CAP};

/// How many sources a note names before it says how many more there are.
const NAMED_IN_NOTE: usize = 3;

/// One source a live tail follows, as its last event left it.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Followed {
    pub(super) host_id: String,
    pub(super) key: String,
    pub(super) label: String,
    pub(super) state: TailState,
}

/// Why a search stopped reading a source early, as the end of a sentence.
fn cut_words(cut: Cut) -> &'static str {
    match cut {
        Cut::Older => "older lines of the range were not read",
        Cut::Bytes => "it stopped at the most bytes a search reads of one source",
        Cut::Time => "it stopped when the time for one source ran out",
    }
}

/// Tone, word and sentence of a source the probe found.
fn probed(view: &LogSourceView) -> (&'static str, &'static str, String) {
    match &view.reason {
        Some(reason) => ("attention", "Not readable", sentence(reason)),
        None => (
            "idle",
            "Ready",
            view.size
                .map(|size| format!("{} now.", bytes(size)))
                .unwrap_or_default(),
        ),
    }
}

/// Tone, word and sentence of a source a search read.
fn searched(outcome: &SourceOutcome) -> (&'static str, &'static str, String) {
    if let Some(reason) = &outcome.reason {
        return ("attention", "Not readable", sentence(reason));
    }
    let mut note = format!(
        "{} of {} matched.",
        outcome.matched,
        count(outcome.scanned, "line", "lines")
    );
    if outcome.unreadable > 0 {
        note.push_str(&format!(
            " {} could not be read as a log line.",
            count(outcome.unreadable, "line", "lines")
        ));
    }
    if !outcome.reader_closed {
        note.push_str(" Its reader on the host was not seen to end.");
    }
    if outcome.cancelled {
        return ("idle", "Stopped", note);
    }
    match outcome.cut {
        Some(cut) => {
            let mut why = cut_words(cut).to_string();
            why[..1].make_ascii_uppercase();
            ("attention", "Cut", format!("{why}. {note}"))
        }
        None => ("live", "Read", note),
    }
}

/// Tone, word and sentence of a source a live tail follows.
fn followed(state: &TailState) -> (&'static str, &'static str, String) {
    match state {
        TailState::Following => ("live", "Following", String::new()),
        TailState::Reattaching { after_ms } => (
            "busy",
            "Re-attaching",
            format!(
                "Its reader ended (a restart or a rotation). It is followed again in {} s.",
                after_ms.div_ceil(1_000).max(1)
            ),
        ),
        TailState::NotReadable { reason, .. } => ("attention", "Not readable", sentence(reason)),
        TailState::Stopped => ("idle", "Stopped", String::new()),
    }
}

/// Every source of the tab, in the order the probe found them: what a tail says about it wins
/// over what the last search said, and that over the probe. A source only a search or a tail
/// knows follows at the end.
pub(super) fn source_rows(
    probes: &[LogSourceView],
    outcomes: &[SourceOutcome],
    tails: &[Followed],
    host_name: impl Fn(&str) -> String,
) -> Vec<MonLogSource> {
    let line = |host_id: &str,
                label: &str,
                component: &str,
                (tone, status, note): (&str, &str, String)| MonLogSource {
        label: plain(label, NAME_CAP).into(),
        component: plain(component, NAME_CAP).into(),
        host: plain(&host_name(host_id), NAME_CAP).into(),
        tone: tone.into(),
        status: status.into(),
        note: note.into(),
    };
    let outcome_of = |host_id: &str, key: &str| {
        outcomes
            .iter()
            .find(|outcome| outcome.host_id == host_id && outcome.key == key)
    };
    let tail_of = |host_id: &str, key: &str| {
        tails
            .iter()
            .find(|tail| tail.host_id == host_id && tail.key == key)
    };
    let mut rows: Vec<MonLogSource> = probes
        .iter()
        .map(|view| {
            let key = view.spec.key();
            let state = match (
                tail_of(&view.host_id, &key),
                outcome_of(&view.host_id, &key),
            ) {
                (Some(tail), _) => followed(&tail.state),
                (None, Some(outcome)) => searched(outcome),
                (None, None) => probed(view),
            };
            line(&view.host_id, &view.label, &view.component, state)
        })
        .collect();
    let probed_already = |host_id: &str, key: &str| {
        probes
            .iter()
            .any(|view| view.host_id == host_id && view.spec.key() == key)
    };
    for tail in tails {
        if !probed_already(&tail.host_id, &tail.key) {
            rows.push(line(&tail.host_id, &tail.label, "", followed(&tail.state)));
        }
    }
    for outcome in outcomes {
        if !probed_already(&outcome.host_id, &outcome.key)
            && tail_of(&outcome.host_id, &outcome.key).is_none()
        {
            rows.push(line(
                &outcome.host_id,
                &outcome.label,
                "",
                searched(outcome),
            ));
        }
    }
    rows
}

/// The sentence over the lines when sources cannot be read: each with its reason, the first
/// few by name. Empty when every source can be read.
pub(super) fn unreadable_note(rows: &[MonLogSource]) -> String {
    let unreadable: Vec<&MonLogSource> = rows
        .iter()
        .filter(|row| row.status == "Not readable")
        .collect();
    if unreadable.is_empty() {
        return String::new();
    }
    let mut text = format!(
        "{} of {} cannot be read.",
        unreadable.len(),
        count(rows.len(), "source", "sources")
    );
    for row in unreadable.iter().take(NAMED_IN_NOTE) {
        text.push_str(&format!(" {}: {}", row.label, row.note));
    }
    if unreadable.len() > NAMED_IN_NOTE {
        text.push_str(&format!(
            " {} more are under Sources.",
            unreadable.len() - NAMED_IN_NOTE
        ));
    }
    text
}

/// What a search left unread, and whether "Read on" can continue it. Empty when no source
/// was cut.
pub(super) fn cut_note(outcomes: &[SourceOutcome]) -> String {
    let cut: Vec<(&SourceOutcome, Cut)> = outcomes
        .iter()
        .filter_map(|outcome| outcome.cut.map(|cut| (outcome, cut)))
        .collect();
    if cut.is_empty() {
        return String::new();
    }
    let mut text = format!(
        "{} of {} stopped early.",
        cut.len(),
        count(outcomes.len(), "source", "sources")
    );
    for (outcome, why) in cut.iter().take(NAMED_IN_NOTE) {
        text.push_str(&format!(
            " {}: {}.",
            plain(&outcome.label, NAME_CAP),
            cut_words(*why)
        ));
    }
    if cut.len() > NAMED_IN_NOTE {
        text.push_str(&format!(
            " {} more are under Sources.",
            cut.len() - NAMED_IN_NOTE
        ));
    }
    if resume_list(outcomes).is_empty() {
        text.push_str(" Narrow the time range or the query to see the rest.");
    } else {
        text.push_str(" Read on continues where they stopped.");
    }
    text
}

/// Where a continued search goes on: every source that says where it stopped.
pub(super) fn resume_list(outcomes: &[SourceOutcome]) -> Vec<ResumeFrom> {
    outcomes
        .iter()
        .filter_map(|outcome| {
            outcome.resume.clone().map(|resume| ResumeFrom {
                host_id: outcome.host_id.clone(),
                key: outcome.key.clone(),
                resume,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests;
