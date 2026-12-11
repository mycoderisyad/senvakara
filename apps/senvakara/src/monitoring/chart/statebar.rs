//! The state bar: what a check or a rule was over a stretch of time (up, down, firing, ...),
//! as a row of coloured pieces with a sentence each.

use std::rc::Rc;

use slint::{ModelRc, VecModel};

use crate::{StateBarView, StateSpan};

use super::clock::{wall_clock, OffsetFn};
use super::units::span_text;

/// The most pieces a bar is drawn with; a busier history is merged down to this.
pub(crate) const MAX_PIECES: usize = 240;

/// What something was during an interval.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum State {
    Ok,
    Pending,
    Firing,
    Up,
    Down,
    /// Nobody looked: before the first check, or while the agent was away.
    Unknown,
}

impl State {
    /// The word the read-out starts with.
    pub(crate) fn word(self) -> &'static str {
        match self {
            State::Ok => "OK",
            State::Pending => "Pending",
            State::Firing => "Firing",
            State::Up => "Up",
            State::Down => "Down",
            State::Unknown => "Unknown",
        }
    }

    /// The name `state-bar.slint` and `Theme.state-hue` know the state by.
    fn key(self) -> &'static str {
        match self {
            State::Ok => "ok",
            State::Pending => "pending",
            State::Firing => "firing",
            State::Up => "up",
            State::Down => "down",
            State::Unknown => "unknown",
        }
    }

    /// Which state wins when several share one piece: the one the user most needs to see.
    fn weight(self) -> u8 {
        match self {
            State::Firing | State::Down => 3,
            State::Pending => 2,
            State::Unknown => 1,
            State::Ok | State::Up => 0,
        }
    }
}

/// A stretch of time in one state, in Unix milliseconds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Interval {
    pub(crate) from_ms: i64,
    pub(crate) to_ms: i64,
    pub(crate) state: State,
}

/// Add a stretch to `out`, growing the last piece when it is in the same state.
fn push(out: &mut Vec<Interval>, from_ms: i64, to_ms: i64, state: State) {
    match out.last_mut() {
        Some(last) if last.state == state => last.to_ms = to_ms,
        _ => out.push(Interval {
            from_ms,
            to_ms,
            state,
        }),
    }
}

/// The pieces of the bar for `from_ms` to `to_ms`, earliest first and without holes: time no
/// interval covers is Unknown, neighbours in the same state are one piece, and where intervals
/// overlap the later one in the list wins.
///
/// More than `max` pieces are merged: the stretch is cut into `max` equal slots and each slot
/// takes the worst state that touches it (down or firing before pending before unknown before
/// fine), so a short outage is widened to one slot and never dropped.
pub(crate) fn pieces(
    intervals: &[Interval],
    from_ms: i64,
    to_ms: i64,
    max: usize,
) -> Vec<Interval> {
    if to_ms <= from_ms {
        return Vec::new();
    }
    // The moments where the state can change, then the state of each stretch between them.
    let mut cuts: Vec<i64> = intervals
        .iter()
        .flat_map(|interval| [interval.from_ms, interval.to_ms])
        .filter(|cut| *cut > from_ms && *cut < to_ms)
        .chain([from_ms, to_ms])
        .collect();
    cuts.sort_unstable();
    cuts.dedup();
    let state_of = |from: i64, to: i64| {
        intervals
            .iter()
            .rev()
            .find(|interval| interval.from_ms <= from && interval.to_ms >= to)
            .map_or(State::Unknown, |interval| interval.state)
    };
    let mut out: Vec<Interval> = Vec::new();
    for pair in cuts.windows(2) {
        push(&mut out, pair[0], pair[1], state_of(pair[0], pair[1]));
    }
    let max = max.max(1);
    if out.len() <= max {
        return out;
    }
    let exact = out;
    let mut out: Vec<Interval> = Vec::new();
    let span = (to_ms - from_ms) as i128;
    let edge = |slot: usize| from_ms + (span * slot as i128 / max as i128) as i64;
    let mut next = 0;
    for slot in 0..max {
        let (slot_from, slot_to) = (edge(slot), edge(slot + 1));
        if slot_to <= slot_from {
            continue;
        }
        while exact[next].to_ms <= slot_from {
            next += 1;
        }
        let worst = exact[next..]
            .iter()
            .take_while(|piece| piece.from_ms < slot_to)
            .map(|piece| piece.state)
            .max_by_key(|state| state.weight())
            .unwrap_or(State::Unknown);
        push(&mut out, slot_from, slot_to, worst);
    }
    out
}

/// What the read-out says for one piece: "Down, Dec 11 12:03 to 12:10 (7 min)".
pub(crate) fn piece_text(piece: &Interval, offset: OffsetFn) -> String {
    let (from, to) = (
        wall_clock(piece.from_ms, offset),
        wall_clock(piece.to_ms, offset),
    );
    let end = if from.date() == to.date() {
        to.format("%H:%M")
    } else {
        to.format("%b %-d %H:%M")
    };
    format!(
        "{}, {} to {} ({})",
        piece.state.word(),
        from.format("%b %-d %H:%M"),
        end,
        span_text(piece.to_ms - piece.from_ms)
    )
}

/// The sentence under the bar while nothing is hovered, and its accessible description: how
/// long each state lasted, worst first ("Down 7 min, Unknown 2 min, Up 51 min").
pub(crate) fn summary(pieces: &[Interval]) -> String {
    let mut totals: Vec<(State, i64)> = Vec::new();
    for piece in pieces {
        let length = piece.to_ms - piece.from_ms;
        match totals.iter_mut().find(|(state, _)| *state == piece.state) {
            Some((_, total)) => *total += length,
            None => totals.push((piece.state, length)),
        }
    }
    totals.sort_by_key(|(state, _)| std::cmp::Reverse(state.weight()));
    let parts: Vec<String> = totals
        .iter()
        .map(|(state, total)| format!("{} {}", state.word(), span_text(*total)))
        .collect();
    if parts.is_empty() {
        "No history in this time range.".to_string()
    } else {
        parts.join(", ")
    }
}

/// The view model of a `StateBar` named `label` for `from_ms` to `to_ms`.
pub(crate) fn state_bar_view(
    label: &str,
    intervals: &[Interval],
    from_ms: i64,
    to_ms: i64,
    offset: OffsetFn,
) -> StateBarView {
    let pieces = pieces(intervals, from_ms, to_ms, MAX_PIECES);
    let span = (to_ms - from_ms).max(1) as f32;
    let spans: Vec<StateSpan> = pieces
        .iter()
        .map(|piece| StateSpan {
            start: (piece.from_ms - from_ms) as f32 / span,
            span: (piece.to_ms - piece.from_ms) as f32 / span,
            state: piece.state.key().into(),
            label: piece_text(piece, offset).into(),
        })
        .collect();
    StateBarView {
        label: label.into(),
        summary: summary(&pieces).into(),
        spans: ModelRc::from(Rc::new(VecModel::from(spans))),
    }
}

#[cfg(test)]
mod tests {
    use slint::Model;

    use super::*;

    const MINUTE: i64 = 60_000;

    fn interval(from_min: i64, to_min: i64, state: State) -> Interval {
        Interval {
            from_ms: from_min * MINUTE,
            to_ms: to_min * MINUTE,
            state,
        }
    }

    #[test]
    fn time_nobody_covered_is_unknown_and_equal_neighbours_are_one_piece() {
        let history = [
            interval(10, 20, State::Up),
            interval(20, 30, State::Up),
            interval(30, 37, State::Down),
            interval(45, 90, State::Up),
        ];
        assert_eq!(
            pieces(&history, 0, 60 * MINUTE, 100),
            [
                interval(0, 10, State::Unknown),
                interval(10, 30, State::Up),
                interval(30, 37, State::Down),
                interval(37, 45, State::Unknown),
                interval(45, 60, State::Up),
            ]
        );
        assert!(pieces(&history, 5, 5, 100).is_empty());
        assert_eq!(
            pieces(&[], 0, MINUTE, 100),
            [interval(0, 1, State::Unknown)]
        );
    }

    #[test]
    fn a_busy_history_is_merged_and_keeps_its_outages() {
        // Up for a day with a one-second outage every ten minutes: 288 pieces.
        let day = 24 * 60 * MINUTE;
        let mut history = vec![Interval {
            from_ms: 0,
            to_ms: day,
            state: State::Up,
        }];
        history.extend((1..=144).map(|index| Interval {
            from_ms: index * 10 * MINUTE - 1_000,
            to_ms: index * 10 * MINUTE,
            state: State::Down,
        }));
        let exact = pieces(&history, 0, day, 1_000);
        assert_eq!(exact.len(), 288);
        let merged = pieces(&history, 0, day, 48);
        assert!(merged.len() <= 48);
        assert!(merged.iter().any(|piece| piece.state == State::Down));
        assert_eq!(merged.first().map(|piece| piece.from_ms), Some(0));
        assert_eq!(merged.last().map(|piece| piece.to_ms), Some(day));
        assert!(merged
            .windows(2)
            .all(|pair| pair[0].to_ms == pair[1].from_ms));
    }

    #[test]
    fn a_piece_reads_as_a_sentence_with_its_word_times_and_length() {
        let jakarta = |_| 7 * 60 * MINUTE;
        // 2026-12-11 05:03 UTC is 12:03 in Jakarta.
        let start = 1_796_965_380_000;
        let piece = Interval {
            from_ms: start,
            to_ms: start + 7 * MINUTE,
            state: State::Down,
        };
        assert_eq!(
            piece_text(&piece, &jakarta),
            "Down, Dec 11 12:03 to 12:10 (7 min)"
        );
        let long = Interval {
            to_ms: start + 26 * 60 * MINUTE,
            state: State::Firing,
            ..piece
        };
        assert_eq!(
            piece_text(&long, &jakarta),
            "Firing, Dec 11 12:03 to Dec 12 14:03 (1 d 2 h)"
        );
    }

    #[test]
    fn the_summary_lists_each_state_worst_first() {
        let history = [
            interval(0, 51, State::Up),
            interval(51, 58, State::Down),
            interval(58, 60, State::Unknown),
        ];
        assert_eq!(
            summary(&pieces(&history, 0, 60 * MINUTE, 100)),
            "Down 7 min, Unknown 2 min, Up 51 min"
        );
        assert_eq!(summary(&[]), "No history in this time range.");
    }

    #[test]
    fn the_view_places_each_piece_by_its_share_of_the_range() {
        let history = [interval(0, 30, State::Ok), interval(30, 60, State::Firing)];
        let view = state_bar_view("Disk full", &history, 0, 60 * MINUTE, &|_| 0);
        let spans: Vec<StateSpan> = view.spans.iter().collect();
        assert_eq!(spans.len(), 2);
        assert_eq!((spans[1].start, spans[1].span), (0.5, 0.5));
        assert_eq!(spans[1].state, "firing");
        assert!(spans[1].label.starts_with("Firing, "));
        assert_eq!(view.summary, "Firing 30 min, OK 30 min");
    }
}
