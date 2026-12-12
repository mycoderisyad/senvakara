//! What the Logs tab says about a search or a tail, and where the keys take the picked line.

use senvakara_app::monitoring::TailState;

use super::super::wording::count;
use super::sources::Followed;

/// The lines Page Up and Page Down move by; a longer step is Home or End.
const PAGE: i32 = 10;

/// What a finished search says over its lines.
pub(super) fn search_status(
    lines: usize,
    sources: usize,
    left_out: usize,
    cancelled: bool,
) -> String {
    let from = count(sources, "source", "sources");
    let mut text = match lines {
        0 => format!("No line matched in {from}."),
        n => format!("{} from {from}.", count(n, "line", "lines")),
    };
    if left_out > 0 {
        text.push_str(&format!(
            " {left_out} more matched and are not shown: narrow the query or the time range."
        ));
    }
    if cancelled {
        text.push_str(" Stopped before the end.");
    }
    text
}

/// What a running search says while its sources report.
pub(super) fn search_progress(read: usize) -> String {
    match read {
        0 => "Searching...".to_string(),
        n => format!("Searching: {} read so far.", count(n, "source", "sources")),
    }
}

/// What a running tail says.
pub(super) fn tail_status(tails: &[Followed], lines: usize) -> String {
    let following = tails
        .iter()
        .filter(|tail| tail.state == TailState::Following)
        .count();
    format!(
        "Following {} of {}. {} on screen.",
        following,
        count(tails.len(), "source", "sources"),
        count(lines, "line", "lines")
    )
}

/// What an ended tail says.
pub(super) fn tail_ended(all_closed: bool) -> String {
    if all_closed {
        "The live tail stopped. Every reader on the hosts has ended.".to_string()
    } else {
        "The live tail stopped. Not every reader on the hosts was seen to end.".to_string()
    }
}

/// How many lines a tail lost; empty when none.
pub(super) fn dropped_text(dropped: u64) -> String {
    match dropped {
        0 => String::new(),
        1 => "1 line was dropped: lines came faster than they could be shown.".to_string(),
        n => format!("{n} lines were dropped: lines came faster than they could be shown."),
    }
}

/// Where Up, Down, a page or Home and End take the picked line. Without a picked line, a step
/// up starts at the newest line and a step down at the oldest.
pub(super) fn step(from: i32, delta: i32, last: i32) -> i32 {
    if from >= 0 {
        return from.saturating_add(delta).clamp(0, last);
    }
    let to_an_end = delta.abs() > PAGE;
    if (delta < 0) == to_an_end {
        0
    } else {
        last
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tail(key: &str, state: TailState) -> Followed {
        Followed {
            host_id: "h1".into(),
            key: key.into(),
            label: key.into(),
            state,
        }
    }

    #[test]
    fn a_finished_search_says_what_it_found_and_what_it_left_out() {
        assert_eq!(search_status(312, 3, 0, false), "312 lines from 3 sources.");
        assert_eq!(
            search_status(0, 1, 0, false),
            "No line matched in 1 source."
        );
        assert_eq!(
            search_status(5_000, 2, 1_204, true),
            "5000 lines from 2 sources. 1204 more matched and are not shown: narrow the query \
             or the time range. Stopped before the end."
        );
    }

    #[test]
    fn a_running_search_counts_the_sources_that_reported() {
        assert_eq!(search_progress(0), "Searching...");
        assert_eq!(search_progress(2), "Searching: 2 sources read so far.");
    }

    #[test]
    fn a_tail_says_how_many_sources_it_follows_and_what_it_lost() {
        let tails = [
            tail("a", TailState::Following),
            tail("b", TailState::Reattaching { after_ms: 500 }),
        ];
        assert_eq!(
            tail_status(&tails, 40),
            "Following 1 of 2 sources. 40 lines on screen."
        );
        assert_eq!(dropped_text(0), "");
        assert!(dropped_text(1).starts_with("1 line was dropped"));
        assert!(dropped_text(250).starts_with("250 lines were dropped"));
    }

    #[test]
    fn the_keys_move_the_picked_line_and_stop_at_the_ends() {
        assert_eq!(step(5, -1, 9), 4);
        assert_eq!(step(5, 10, 9), 9);
        assert_eq!(step(5, -1_000_000, 9), 0);
        // Nothing picked: Up starts at the newest, Down at the oldest, Home and End at theirs.
        assert_eq!(step(-1, -1, 9), 9);
        assert_eq!(step(-1, 1, 9), 0);
        assert_eq!(step(-1, -1_000_000, 9), 0);
        assert_eq!(step(-1, 1_000_000, 9), 9);
    }

    #[test]
    fn an_ended_tail_says_whether_every_reader_was_seen_to_end() {
        assert!(tail_ended(true).ends_with("Every reader on the hosts has ended."));
        assert!(tail_ended(false).ends_with("Not every reader on the hosts was seen to end."));
    }
}
