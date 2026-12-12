//! A search or a live tail of the Logs tab: starting and stopping it, taking in what it sends,
//! and the line whose detail is shown.

use std::rc::Rc;
use std::sync::atomic::Ordering;

use senvakara_app::monitoring::{
    LogSearch, LogTail, ResumeFrom, SearchEvent, TailEvent, MAX_RESULTS,
};
use slint::{ComponentHandle, Model};

use crate::{App, MonLogLine, Monitoring};

use super::super::chart::{local_offset_ms, ChartSpec, Series, Unit};
use super::super::now_ms;
use super::super::wording::said;
use super::lines::{detail_text, detail_title, row, Added, Counts};
use super::sources::{cut_note, resume_list, Followed};
use super::words::{dropped_text, search_progress, search_status, step, tail_ended, tail_status};
use super::{sink, Event, Mode, Run, CHART_EMPTY};

/// What the chart says while a tail runs: a tail has no time range to count over.
const CHART_TAIL: &str = "The count over time is drawn for a search, not for a live tail.";

impl App {
    /// "Search": read the time range on screen anew.
    pub(in crate::monitoring) fn monitoring_logs_run_search(self: &Rc<Self>) {
        let Some(group) = self.monitoring_logs_group() else {
            return;
        };
        // A live range follows the clock only when asked: the search reads up to now.
        group.tick(now_ms());
        let (from_ms, to_ms) = group.window();
        self.monitoring_logs_start_search(
            Vec::new(),
            (from_ms.div_euclid(1_000), to_ms.div_euclid(1_000) + 1),
        );
    }

    /// "Read on": continue the last search where its sources stopped; the lines it finds
    /// join those on screen.
    pub(in crate::monitoring) fn monitoring_logs_continue(self: &Rc<Self>) {
        let resume = resume_list(&self.mon.logs.outcomes.borrow());
        let (Some(range), false) = (self.mon.logs.searched.get(), resume.is_empty()) else {
            return;
        };
        self.monitoring_logs_start_search(resume, range);
    }

    fn monitoring_logs_start_search(self: &Rc<Self>, resume: Vec<ResumeFrom>, range: (i64, i64)) {
        let logs = &self.mon.logs;
        let Some(scope) = self.monitoring_logs_scope() else {
            return;
        };
        let query = logs.query.borrow().trim().to_string();
        self.monitoring_logs_query_edited(&query);
        if !self.monitoring_logs_query_problem(&query).is_empty() {
            return;
        }
        let continued = !resume.is_empty();
        self.monitoring_logs_end_run();
        if !continued {
            self.monitoring_logs_clear_lines();
            logs.outcomes.borrow_mut().clear();
            self.monitoring_logs_chart(Vec::new(), "Matching lines over time", CHART_EMPTY);
        }
        logs.tails.borrow_mut().clear();
        logs.dropped.set(0);
        let search = LogSearch {
            scope,
            query,
            start: range.0,
            end: range.1,
            max_results: MAX_RESULTS,
            line_cap: None,
            byte_cap: None,
            named_files: self.monitoring_named_files(),
            resume,
        };
        match self
            .backend
            .monitoring_logs_search(search, sink(&logs.inbox, Event::Search))
        {
            Ok(id) => {
                *logs.run.borrow_mut() = Run {
                    id: Some(id),
                    mode: Mode::Searching,
                    stopping: false,
                    continued,
                };
                logs.searched.set(Some(range));
                *logs.status.borrow_mut() = search_progress(0);
            }
            Err(error) => *logs.status.borrow_mut() = said(&error),
        }
        self.monitoring_logs_publish_state();
        self.monitoring_logs_publish_sources(false);
    }

    /// "Live tail" was switched: follow the sources from now, or stop following.
    pub(in crate::monitoring) fn monitoring_logs_tail_toggled(self: &Rc<Self>, on: bool) {
        if !on {
            self.monitoring_logs_user_stop();
            return;
        }
        let logs = &self.mon.logs;
        let Some(scope) = self.monitoring_logs_scope() else {
            return;
        };
        let query = logs.query.borrow().trim().to_string();
        self.monitoring_logs_query_edited(&query);
        if !self.monitoring_logs_query_problem(&query).is_empty() {
            self.monitoring_logs_publish_state();
            return;
        }
        self.monitoring_logs_end_run();
        self.monitoring_logs_clear_lines();
        logs.outcomes.borrow_mut().clear();
        logs.tails.borrow_mut().clear();
        logs.dropped.set(0);
        logs.searched.set(None);
        self.monitoring_logs_chart(Vec::new(), "Matching lines over time", CHART_TAIL);
        let tail = LogTail {
            scope,
            query: (!query.is_empty()).then_some(query),
            named_files: self.monitoring_named_files(),
        };
        match self
            .backend
            .monitoring_logs_tail(tail, sink(&logs.inbox, Event::Tail))
        {
            Ok(id) => {
                *logs.run.borrow_mut() = Run {
                    id: Some(id),
                    mode: Mode::Tailing,
                    stopping: false,
                    continued: false,
                };
                *logs.status.borrow_mut() = "Starting the live tail...".to_string();
            }
            Err(error) => *logs.status.borrow_mut() = said(&error),
        }
        self.monitoring_logs_publish_state();
        self.monitoring_logs_publish_sources(false);
    }

    /// "Stop": ask the run to end. Its last event follows once the remote readers have ended,
    /// and what it found so far stays on screen.
    pub(in crate::monitoring) fn monitoring_logs_user_stop(&self) {
        let logs = &self.mon.logs;
        let id = {
            let mut run = logs.run.borrow_mut();
            if run.mode == Mode::Idle || run.stopping {
                return;
            }
            run.stopping = true;
            run.id
        };
        if let Some(id) = id {
            let _ = self.backend.monitoring_logs_stop(id);
        }
        *logs.status.borrow_mut() = "Stopping...".to_string();
        self.monitoring_logs_publish_state();
    }

    /// Drop the run without waiting for its last event: the tab is left, or another run
    /// takes its place. The backend ends the remote readers.
    pub(super) fn monitoring_logs_end_run(&self) {
        let logs = &self.mon.logs;
        logs.inbox.token.fetch_add(1, Ordering::AcqRel);
        logs.inbox.arrivals.lock().unwrap().clear();
        let run = std::mem::take(&mut *logs.run.borrow_mut());
        if let Some(id) = run.id {
            let _ = self.backend.monitoring_logs_stop(id);
        }
    }

    fn monitoring_logs_clear_lines(&self) {
        let logs = &self.mon.logs;
        logs.kept.borrow_mut().clear();
        logs.line_model.set_vec(Vec::new());
        logs.cursor.set(-1);
    }

    /// Give the chart of the tab its lines, its title and what it says while empty.
    fn monitoring_logs_chart(&self, series: Vec<Series>, title: &str, empty: &str) {
        let Some(group) = self.monitoring_logs_group() else {
            return;
        };
        let chart = self.mon.logs.chart.get();
        group.set_spec(
            chart,
            ChartSpec {
                title: title.into(),
                unit: Unit::Count,
                empty: empty.into(),
                ..ChartSpec::default()
            },
        );
        group.set_series(chart, series);
    }

    /// Take in what the sinks queued, then draw the tab once.
    pub(crate) fn monitoring_logs_drain(self: &Rc<Self>) {
        let logs = &self.mon.logs;
        logs.inbox.dirty.store(false, Ordering::Release);
        let arrivals = std::mem::take(&mut *logs.inbox.arrivals.lock().unwrap());
        let token = logs.inbox.token.load(Ordering::Acquire);
        if logs.entered.borrow().is_none() || arrivals.is_empty() {
            return;
        }
        let mut sources_changed = false;
        for (from, event) in arrivals {
            // An event of a run that was dropped meanwhile.
            if from != token {
                continue;
            }
            match event {
                Event::Search(event) => sources_changed |= self.monitoring_logs_search_event(event),
                Event::Tail(event) => sources_changed |= self.monitoring_logs_tail_event(event),
            }
        }
        if sources_changed {
            self.monitoring_logs_publish_sources(false);
        }
        self.monitoring_logs_publish_state();
    }

    /// One event of the search. Returns whether the sources changed.
    fn monitoring_logs_search_event(&self, event: SearchEvent) -> bool {
        let logs = &self.mon.logs;
        match event {
            SearchEvent::Source { outcome } => {
                let mut outcomes = logs.outcomes.borrow_mut();
                match outcomes
                    .iter_mut()
                    .find(|known| known.host_id == outcome.host_id && known.key == outcome.key)
                {
                    Some(known) => *known = outcome,
                    None => outcomes.push(outcome),
                }
                if !logs.run.borrow().stopping {
                    *logs.status.borrow_mut() = search_progress(outcomes.len());
                }
                return true;
            }
            SearchEvent::Page { lines } => {
                let added = logs.kept.borrow_mut().merge(lines);
                self.monitoring_logs_rows(added);
            }
            SearchEvent::Histogram { histogram } => {
                // A continued search counts only what it read again: the chart then counts
                // the lines on screen instead, when the search is done.
                if !logs.run.borrow().continued {
                    self.monitoring_logs_chart(
                        Counts::of_histogram(&histogram).series(),
                        "Matching lines over time",
                        "No line matched in this time range.",
                    );
                }
            }
            SearchEvent::Done {
                left_out,
                cancelled,
                ..
            } => {
                let run = std::mem::take(&mut *logs.run.borrow_mut());
                if let (true, Some((start, end))) = (run.continued, logs.searched.get()) {
                    let counts =
                        Counts::of_lines(logs.kept.borrow().lines(), start * 1_000, end * 1_000);
                    self.monitoring_logs_chart(
                        counts.series(),
                        "Lines on screen over time",
                        "No line matched in this time range.",
                    );
                }
                *logs.status.borrow_mut() = search_status(
                    logs.kept.borrow().lines().len(),
                    logs.outcomes.borrow().len(),
                    left_out,
                    cancelled,
                );
                logs.revision.set(logs.revision.get().wrapping_add(1));
            }
        }
        false
    }

    /// One event of the tail. Returns whether the sources changed.
    fn monitoring_logs_tail_event(&self, event: TailEvent) -> bool {
        let logs = &self.mon.logs;
        let mut sources_changed = false;
        match event {
            TailEvent::Source {
                host_id,
                key,
                label,
                state,
            } => {
                let mut tails = logs.tails.borrow_mut();
                match tails
                    .iter_mut()
                    .find(|tail| tail.host_id == host_id && tail.key == key)
                {
                    Some(tail) => tail.state = state,
                    None => tails.push(Followed {
                        host_id,
                        key,
                        label,
                        state,
                    }),
                }
                sources_changed = true;
            }
            TailEvent::Lines { lines } => {
                let offset = local_offset_ms;
                let rows: Vec<MonLogLine> = lines.iter().map(|line| row(line, &offset)).collect();
                let dropped = logs.kept.borrow_mut().follow(lines);
                for row in rows {
                    logs.line_model.push(row);
                }
                for _ in 0..dropped.min(logs.line_model.row_count()) {
                    logs.line_model.remove(0);
                }
                // The line whose detail is shown moved up with the rest, or is gone.
                let cursor = logs.cursor.get();
                if cursor >= 0 {
                    logs.cursor.set((cursor - dropped as i32).max(-1));
                }
                logs.revision.set(logs.revision.get().wrapping_add(1));
            }
            TailEvent::Dropped { count } => {
                logs.dropped.set(logs.dropped.get().saturating_add(count));
            }
            TailEvent::Ended { all_closed } => {
                *logs.run.borrow_mut() = Run::default();
                *logs.status.borrow_mut() = tail_ended(all_closed);
                return false;
            }
        }
        if logs.run.borrow().mode == Mode::Tailing && !logs.run.borrow().stopping {
            *logs.status.borrow_mut() =
                tail_status(&logs.tails.borrow(), logs.kept.borrow().lines().len());
        }
        sources_changed
    }

    /// Write the rows of the list after lines were taken in.
    fn monitoring_logs_rows(&self, added: Added) {
        let logs = &self.mon.logs;
        let kept = logs.kept.borrow();
        let offset = local_offset_ms;
        match added {
            Added::Nothing => {}
            Added::Appended(count) => {
                let lines = kept.lines();
                for line in &lines[lines.len() - count..] {
                    logs.line_model.push(row(line, &offset));
                }
            }
            Added::Rewritten => {
                logs.line_model.set_vec(
                    kept.lines()
                        .iter()
                        .map(|line| row(line, &offset))
                        .collect::<Vec<_>>(),
                );
                logs.cursor.set(-1);
            }
        }
    }

    /// Draw the state of the tab: what runs, what it says, and the line that is picked.
    pub(super) fn monitoring_logs_publish_state(&self) {
        let Some(ui) = self.ui.upgrade() else { return };
        let view = ui.global::<Monitoring>();
        let logs = &self.mon.logs;
        let (mode, stopping) = {
            let run = logs.run.borrow();
            (run.mode, run.stopping)
        };
        view.set_log_mode(
            match mode {
                Mode::Idle => "idle",
                Mode::Searching => "searching",
                Mode::Tailing => "tailing",
            }
            .into(),
        );
        view.set_log_stopping(stopping);
        view.set_log_status(logs.status.borrow().as_str().into());
        view.set_log_dropped(dropped_text(logs.dropped.get()).into());
        let idle = mode == Mode::Idle;
        let outcomes = logs.outcomes.borrow();
        view.set_log_cut(
            if idle {
                cut_note(&outcomes)
            } else {
                String::new()
            }
            .into(),
        );
        view.set_log_can_continue(
            idle && logs.searched.get().is_some() && !resume_list(&outcomes).is_empty(),
        );
        let cursor = logs.cursor.get();
        let kept = logs.kept.borrow();
        let offset = local_offset_ms;
        let picked = usize::try_from(cursor)
            .ok()
            .and_then(|index| kept.lines().get(index));
        view.set_log_cursor(if picked.is_some() { cursor } else { -1 });
        view.set_log_detail_title(
            picked
                .map(|line| detail_title(line, &offset))
                .unwrap_or_default()
                .into(),
        );
        view.set_log_detail(
            picked
                .map(|line| detail_text(&line.message))
                .unwrap_or_default()
                .into(),
        );
        view.set_log_revision(logs.revision.get());
    }

    /// A line was clicked: show its detail. A second click on it closes the detail.
    pub(in crate::monitoring) fn monitoring_logs_line_picked(&self, index: i32) {
        let logs = &self.mon.logs;
        let last = logs.kept.borrow().lines().len() as i32 - 1;
        let picked = if index == logs.cursor.get() {
            -1
        } else {
            index.clamp(-1, last)
        };
        logs.cursor.set(picked);
        self.monitoring_logs_publish_state();
    }

    /// Up or Down in the list: move to the line before or after.
    pub(in crate::monitoring) fn monitoring_logs_line_step(&self, delta: i32) {
        let logs = &self.mon.logs;
        let last = logs.kept.borrow().lines().len() as i32 - 1;
        if last < 0 {
            return;
        }
        let from = logs.cursor.get();
        let cursor = step(from, delta, last);
        logs.cursor.set(cursor);
        self.monitoring_logs_publish_state();
    }
}
