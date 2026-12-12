//! A container source read through the read-only Docker gate
//! (MON-IMPL-47): `GET /containers/{name}/logs?follow=1&timestamps=1`,
//! which serves every log driver that keeps logs (json-file, local,
//! journald), from the time of the last counted line.
//!
//! Docker's `since` is inclusive, so a re-attach at that time gets the
//! lines of that time again; [`Saved::Time`] remembers how many of them
//! were counted and they are skipped. A stream ends when the container
//! stops; the worker re-attaches after [`REATTACH_MIN`], doubling up to
//! [`REATTACH_MAX`] while no line comes. Without a gate socket it reads the
//! container's journal for [`JOURNAL_ROUND`] and then asks the gate again.
//! Switching between the two starts with new lines only: the positions of
//! the gate and of the journal do not translate, and a line is never
//! counted twice.

use std::time::{Duration, Instant};

use senvakara_monitor_core::logline::{LineReader, LineSplitter, Timestamp};
use senvakara_monitor_core::logquery::JournalSelector;
use senvakara_monitor_core::protocol::SourceState;

use super::child::{Output, Running, Spawned};
use super::worker::{Saved, Worker, JOURNAL_WAIT};
use crate::gate::client::{self, logs_target};
use crate::gate::{GateConnect, GateError};

/// Before the first re-attach after a stream ended or the gate failed.
pub(super) const REATTACH_MIN: Duration = Duration::from_secs(2);
/// The longest wait between two attaches.
const REATTACH_MAX: Duration = Duration::from_secs(60);
/// How long the journal is read when the gate is not there.
const JOURNAL_ROUND: Duration = Duration::from_secs(60);

impl Worker {
    pub(super) fn follow_container(&self, selector: &JournalSelector, gate: &dyn GateConnect) {
        let name = match selector {
            JournalSelector::Container(name) | JournalSelector::ContainerId(name) => name.clone(),
            other => return self.follow_journal_of(other),
        };
        let mut wait = REATTACH_MIN;
        loop {
            if self.stopped() {
                return;
            }
            let since = match &self.shared.lock().unwrap().position {
                Some(Saved::Time { at, seen }) => Some((*at, *seen)),
                _ => None,
            };
            let target = logs_target(
                &name,
                since.map(|(at, _)| Timestamp::from_unix_nanos(at)),
                None,
                true,
            );
            match client::get(gate, &target, None) {
                Ok(answer) => {
                    self.shared.lock().unwrap().set(SourceState::Following, "");
                    let (output, stop) = answer.into_log_text();
                    match Running::read(Spawned { output, stop }) {
                        Ok(running) => match self.read_gate(&running, &name, since) {
                            None => return,
                            Some(true) => wait = REATTACH_MIN,
                            Some(false) => {}
                        },
                        Err(error) => self.shared.lock().unwrap().set(
                            SourceState::Failed,
                            format!("cannot read the Docker gate: {error}"),
                        ),
                    }
                }
                Err(GateError::Absent) => {
                    let mut cursor = self.saved_cursor();
                    let until = Some(Instant::now() + JOURNAL_ROUND);
                    if !self.journal_round(selector, true, false, &mut cursor, until) {
                        return;
                    }
                }
                Err(GateError::NoSuchContainer(message)) => self
                    .shared
                    .lock()
                    .unwrap()
                    .set(SourceState::Missing, message),
                Err(error) => self
                    .shared
                    .lock()
                    .unwrap()
                    .set(SourceState::Failed, error.to_string()),
            }
            if !self.pause(wait) {
                return;
            }
            wait = (wait * 2).min(REATTACH_MAX);
        }
    }

    /// A selector that names no container: read as a journal.
    fn follow_journal_of(&self, selector: &JournalSelector) {
        let mut cursor = self.saved_cursor();
        while self.journal_round(selector, true, false, &mut cursor, None) {
            if !self.pause(super::worker::RESTART_AFTER) {
                return;
            }
        }
    }

    /// Counts the lines of one stream after `since`. `None` when the worker
    /// stopped; otherwise whether any line came before the stream ended.
    fn read_gate(&self, running: &Running, name: &str, since: Option<(i64, u32)>) -> Option<bool> {
        let mut reader = LineReader::container(self.origin.clone(), name, None);
        let mut splitter = LineSplitter::new();
        let floor = since.map_or(i64::MIN, |(at, _)| at);
        let mut replayed = since.map_or(0, |(_, seen)| seen);
        let (mut at, mut seen) = since.unwrap_or((i64::MIN, 0));
        let mut counted = false;
        loop {
            if self.stopped() {
                return None;
            }
            let bytes = match running.next(JOURNAL_WAIT) {
                Output::Bytes(bytes) => bytes,
                Output::Quiet => continue,
                Output::Ended => return Some(counted),
            };
            let mut shared = self.shared.lock().unwrap();
            for raw in splitter.push(&bytes) {
                let Ok(line) = reader.read(&raw) else {
                    continue;
                };
                let time = line.time.unix_nanos();
                if time < floor {
                    continue;
                }
                if time == floor && replayed > 0 {
                    replayed -= 1;
                    continue;
                }
                if time > at {
                    (at, seen) = (time, 1);
                } else if time == at {
                    seen = seen.saturating_add(1);
                }
                shared.digest.observe(&line, &raw.bytes);
                counted = true;
            }
            if at != i64::MIN {
                let position = Some(Saved::Time { at, seen });
                if position != shared.position {
                    shared.position = position;
                    shared.position_dirty = true;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests;
