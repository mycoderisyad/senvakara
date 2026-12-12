//! Tests of what the Logs tab says about its sources.

use senvakara_app::monitoring::{NotReadable, Resume, SourceSpec};

use super::*;

fn probe(unit: &str, reason: Option<&str>) -> LogSourceView {
    LogSourceView {
        host_id: "h1".into(),
        app: "shop".into(),
        component_id: "c1".into(),
        component: "web".into(),
        spec: SourceSpec::Unit { unit: unit.into() },
        label: format!("journal {unit}"),
        size: None,
        not_readable: reason.map(|_| NotReadable::NoJournal),
        reason: reason.map(str::to_string),
    }
}

fn outcome(unit: &str, cut: Option<Cut>, resume: Option<Resume>) -> SourceOutcome {
    SourceOutcome {
        host_id: "h1".into(),
        key: format!("unit:{unit}"),
        label: format!("journal {unit}"),
        scanned: 200,
        matched: 12,
        unreadable: 0,
        cut,
        resume,
        not_readable: None,
        reason: None,
        cancelled: false,
        reader_closed: true,
    }
}

fn tail(unit: &str, state: TailState) -> Followed {
    Followed {
        host_id: "h1".into(),
        key: format!("unit:{unit}"),
        label: format!("journal {unit}"),
        state,
    }
}

fn host(id: &str) -> String {
    format!("host {id}")
}

fn states(rows: &[MonLogSource]) -> Vec<(String, String)> {
    rows.iter()
        .map(|row| (row.label.to_string(), row.status.to_string()))
        .collect()
}

#[test]
fn an_unreadable_source_shows_its_reason_as_a_sentence() {
    let probes = [
        probe("web.service", None),
        probe("db.service", Some("The host keeps no journal files")),
    ];
    let rows = source_rows(&probes, &[], &[], host);
    assert_eq!(rows[0].status, "Ready");
    assert_eq!(rows[0].host, "host h1");
    assert_eq!(rows[1].status, "Not readable");
    assert_eq!(rows[1].tone, "attention");
    assert_eq!(rows[1].note, "The host keeps no journal files.");
    assert_eq!(
        unreadable_note(&rows),
        "1 of 2 sources cannot be read. journal db.service: The host keeps no journal files."
    );
    assert_eq!(unreadable_note(&rows[..1]), "");
}

#[test]
fn a_tail_wins_over_a_search_and_a_search_over_the_probe() {
    let probes = [probe("web.service", None), probe("db.service", None)];
    let outcomes = [
        outcome("web.service", None, None),
        outcome("db.service", None, None),
    ];
    let tails = [tail(
        "web.service",
        TailState::Reattaching { after_ms: 1_500 },
    )];
    let rows = source_rows(&probes, &outcomes, &tails, host);
    assert_eq!(
        states(&rows),
        [
            (
                "journal web.service".to_string(),
                "Re-attaching".to_string()
            ),
            ("journal db.service".to_string(), "Read".to_string()),
        ]
    );
    assert!(rows[0].note.ends_with("It is followed again in 2 s."));
    assert_eq!(rows[1].note, "12 of 200 lines matched.");
}

#[test]
fn a_source_only_a_run_knows_is_listed_once_at_the_end() {
    let tails = [tail("new.service", TailState::Following)];
    let outcomes = [
        outcome("new.service", None, None),
        outcome("old.service", None, None),
    ];
    let rows = source_rows(&[probe("web.service", None)], &outcomes, &tails, host);
    assert_eq!(
        states(&rows),
        [
            ("journal web.service".to_string(), "Ready".to_string()),
            ("journal new.service".to_string(), "Following".to_string()),
            ("journal old.service".to_string(), "Read".to_string()),
        ]
    );
}

#[test]
fn a_stopped_or_unconfirmed_reader_is_said() {
    let mut stopped = outcome("web.service", None, None);
    stopped.cancelled = true;
    stopped.reader_closed = false;
    let rows = source_rows(&[], &[stopped], &[], host);
    assert_eq!(rows[0].status, "Stopped");
    assert!(rows[0]
        .note
        .ends_with("Its reader on the host was not seen to end."));
    let gone = tail(
        "web.service",
        TailState::NotReadable {
            not_readable: NotReadable::Gone,
            reason: "The container is gone or Docker could not read it".into(),
        },
    );
    let rows = source_rows(&[], &[], &[gone], host);
    assert_eq!(rows[0].status, "Not readable");
    assert_eq!(
        rows[0].note,
        "The container is gone or Docker could not read it."
    );
}

#[test]
fn a_cut_search_says_what_was_left_and_offers_to_read_on() {
    let whole = outcome("db.service", None, None);
    assert_eq!(cut_note(std::slice::from_ref(&whole)), "");
    let older = outcome(
        "web.service",
        Some(Cut::Older),
        Some(Resume::BeforeOffset { offset: 4_096 }),
    );
    let outcomes = [older, whole];
    assert_eq!(
        cut_note(&outcomes),
        "1 of 2 sources stopped early. journal web.service: older lines of the range were not \
         read. Read on continues where they stopped."
    );
    let resume = resume_list(&outcomes);
    assert_eq!(resume.len(), 1);
    assert_eq!(
        (resume[0].host_id.as_str(), resume[0].key.as_str()),
        ("h1", "unit:web.service")
    );
    let rows = source_rows(&[], &outcomes, &[], host);
    assert_eq!(rows[0].status, "Cut");
    assert!(rows[0]
        .note
        .starts_with("Older lines of the range were not read. 12 of 200"));
}

#[test]
fn a_cut_without_a_place_to_continue_says_how_to_see_the_rest() {
    let timed_out = outcome("web.service", Some(Cut::Time), None);
    assert!(resume_list(std::slice::from_ref(&timed_out)).is_empty());
    assert!(cut_note(&[timed_out]).ends_with("Narrow the time range or the query to see the rest."));
}
