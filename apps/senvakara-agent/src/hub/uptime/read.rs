//! The read answers of `hub_uptime`: current status, stored results,
//! incidents, availability and the signals the hub's rules watch.

use std::io;
use std::sync::atomic::{AtomicBool, Ordering};

use senvakara_monitor_core::protocol::{
    to_payload, AvailabilityAnswer, AvailabilityQuery, CheckStatus, End, EndStatus, ErrorCode,
    ErrorReply, Frame, HubSignal, IncidentsPage, IncidentsQuery, Kind, ResultsChunk, ResultsRead,
    ResultsTier, SignalList, StatusList, Target, MAX_INCIDENTS_PER_PAGE,
};
use senvakara_monitor_core::rules::Value;
use senvakara_monitor_core::uptime::{availability, Availability, Status};

use super::{interval_of, store_failed};
use crate::hub::store::{hour_of, DAY_MS, HOUR_MS, RAW_DAYS};
use crate::hub::Hub;

/// Raw results per CHUNK of `hub.results.read` (about 60 bytes each).
const RESULTS_PER_CHUNK: u32 = 1_000;
/// Hours per CHUNK (about 250 bytes each).
const HOURS_PER_CHUNK: u32 = 500;

fn status_word(status: Status) -> &'static str {
    match status {
        Status::Unknown => "unknown",
        Status::Up => "up",
        Status::Down => "down",
    }
}

impl Hub {
    /// Every check with its status, latest result and open incident
    /// (`hub.status`).
    pub(crate) fn status(&self) -> Result<StatusList, ErrorReply> {
        let store = self.store.lock().unwrap();
        let mut checks = Vec::new();
        for check in store.stored_checks().map_err(store_failed)? {
            let id = &check.spec.id;
            checks.push(CheckStatus {
                last: store.last_result(id).map_err(store_failed)?,
                open_incident: store.open_incident(id).map_err(store_failed)?,
                id: id.clone(),
                name: check.spec.name.clone(),
                kind: check.spec.target.kind().to_owned(),
                status: check.tracker.status(),
                days_left: check.days_left,
                paused: check.spec.paused,
            });
        }
        Ok(StatusList { checks })
    }

    /// One page of incidents, newest first (`hub.incidents`).
    pub(crate) fn incidents(&self, query: &IncidentsQuery) -> Result<IncidentsPage, ErrorReply> {
        let limit = query.limit.clamp(1, MAX_INCIDENTS_PER_PAGE);
        let incidents = self
            .store
            .lock()
            .unwrap()
            .incidents(query.check_id.as_deref(), query.before_id, limit)
            .map_err(store_failed)?;
        let full = incidents.len() == limit as usize;
        Ok(IncidentsPage {
            next_before_id: full.then(|| incidents.last().map(|row| row.id)).flatten(),
            incidents,
        })
    }

    /// Up, down, no-data and maintenance time of one check over a range,
    /// counted with `uptime::availability` from stored results while the
    /// range is within raw retention, else summed from hourly roll-ups
    /// (`hub.availability`).
    pub(crate) fn availability(
        &self,
        query: &AvailabilityQuery,
    ) -> Result<AvailabilityAnswer, ErrorReply> {
        if query.to_ms <= query.from_ms {
            return Err(ErrorReply::new(
                ErrorCode::BadParams,
                "from_ms must be before to_ms",
            ));
        }
        let store = self.store.lock().unwrap();
        let check = store
            .stored_check(&query.check_id)
            .map_err(store_failed)?
            .ok_or_else(|| ErrorReply::new(ErrorCode::NotFound, "no such check"))?;
        let now = self.now_ms();
        if query.from_ms >= now - RAW_DAYS * DAY_MS {
            let interval = interval_of(&check.spec);
            let windows = store
                .maintenance_for(&query.check_id)
                .map_err(store_failed)?;
            let carry = i64::try_from(interval).unwrap_or(0).saturating_mul(2_000);
            let mut counted = Availability::default();
            let mut rows = 0u64;
            // A day at a time, so one call never holds a month of rows; the
            // sum is exact because each piece reads the results that reach
            // into it.
            let mut start = query.from_ms;
            while start < query.to_ms {
                let end = (start + DAY_MS).min(query.to_ms);
                let results = store
                    .outcomes(&query.check_id, start.saturating_sub(carry), end)
                    .map_err(store_failed)?;
                rows += results
                    .iter()
                    .filter(|result| result.at_ms >= start)
                    .count() as u64;
                let part = availability(&results, interval, start, end, &windows);
                counted.up_ms += part.up_ms;
                counted.down_ms += part.down_ms;
                counted.no_data_ms += part.no_data_ms;
                counted.maintenance_ms += part.maintenance_ms;
                start = end;
            }
            return Ok(AvailabilityAnswer {
                source: ResultsTier::Raw,
                from_ms: query.from_ms,
                to_ms: query.to_ms,
                percent: counted.percent(),
                counted,
                rows,
            });
        }
        let from = hour_of(query.from_ms);
        let to = hour_of(query.to_ms + HOUR_MS - 1);
        let (mut counted, rows) = store
            .hours_sum(&query.check_id, from, to)
            .map_err(store_failed)?;
        // An hour without a row had no result at all: no data.
        let missing = ((to - from) / HOUR_MS).saturating_sub(i64::try_from(rows).unwrap_or(0));
        counted.no_data_ms += missing * HOUR_MS;
        Ok(AvailabilityAnswer {
            source: ResultsTier::Hour,
            from_ms: from,
            to_ms: to,
            percent: counted.percent(),
            counted,
            rows,
        })
    }

    /// `uptime.status` of every check and `tls.days_left` of every
    /// certificate check that has read its certificate. A paused check
    /// gives neither: its rules see no value, not a stale one.
    pub(crate) fn uptime_signals(&self, into: &mut SignalList) -> Result<(), ErrorReply> {
        let store = self.store.lock().unwrap();
        for check in store.stored_checks().map_err(store_failed)? {
            if check.spec.paused {
                continue;
            }
            into.signals.push(HubSignal {
                subject: check.spec.id.clone(),
                signal: "uptime.status".to_owned(),
                value: Value::Text(status_word(check.tracker.status()).to_owned()),
            });
            if let (Target::Certificate { .. }, Some(days)) = (&check.spec.target, check.days_left)
            {
                into.signals.push(HubSignal {
                    subject: check.spec.id.clone(),
                    signal: "tls.days_left".to_owned(),
                    value: Value::Number(days as f64),
                });
            }
        }
        Ok(())
    }
}

/// Streams the results of one check (`hub.results.read`) as CHUNKs and
/// returns the END. `auto` reads raw results when the range starts within
/// their retention, hourly roll-ups otherwise.
pub(crate) fn stream_results(
    hub: &Hub,
    id: u32,
    params: &ResultsRead,
    cancel: &AtomicBool,
    send: &mut dyn FnMut(&Frame) -> io::Result<()>,
) -> io::Result<Frame> {
    if params.to_ms <= params.from_ms {
        let reply = ErrorReply::new(ErrorCode::BadParams, "from_ms must be before to_ms");
        return Ok(reply.to_frame(id));
    }
    match hub.store.lock().unwrap().stored_check(&params.check_id) {
        Ok(Some(_)) => {}
        Ok(None) => return Ok(ErrorReply::new(ErrorCode::NotFound, "no such check").to_frame(id)),
        Err(error) => return Ok(store_failed(error).to_frame(id)),
    }
    let tier = match params.tier {
        ResultsTier::Auto if params.from_ms >= hub.now_ms() - RAW_DAYS * DAY_MS => ResultsTier::Raw,
        ResultsTier::Auto => ResultsTier::Hour,
        tier => tier,
    };
    let mut from = params.from_ms;
    loop {
        if cancel.load(Ordering::SeqCst) {
            return Ok(End::new(EndStatus::Cancelled, "cancelled").to_frame(id));
        }
        let page = {
            let store = hub.store.lock().unwrap();
            if tier == ResultsTier::Raw {
                store
                    .results(&params.check_id, from, params.to_ms, RESULTS_PER_CHUNK)
                    .map(|results| {
                        let next = results.last().map(|last| last.at_ms + 1);
                        let full = results.len() == RESULTS_PER_CHUNK as usize;
                        (
                            ResultsChunk {
                                tier,
                                results,
                                hours: Vec::new(),
                            },
                            next.filter(|_| full),
                        )
                    })
            } else {
                store
                    .hours(&params.check_id, from, params.to_ms, HOURS_PER_CHUNK)
                    .map(|hours| {
                        let next = hours.last().map(|last| last.hour_ms + 1);
                        let full = hours.len() == HOURS_PER_CHUNK as usize;
                        (
                            ResultsChunk {
                                tier,
                                results: Vec::new(),
                                hours,
                            },
                            next.filter(|_| full),
                        )
                    })
            }
        };
        let (chunk, next) = match page {
            Ok(page) => page,
            Err(error) => {
                let end = End::new(EndStatus::Failed, format!("the hub store failed: {error}"));
                return Ok(end.to_frame(id));
            }
        };
        if !chunk.results.is_empty() || !chunk.hours.is_empty() {
            match to_payload(&chunk) {
                Ok(payload) => send(&Frame::new(Kind::Chunk, id, payload))?,
                Err(error) => {
                    return Ok(End::new(EndStatus::Failed, error.to_string()).to_frame(id));
                }
            }
        }
        match next {
            Some(next) => from = next,
            None => return Ok(End::new(EndStatus::Complete, "").to_frame(id)),
        }
    }
}
