//! The containers of the host through the read-only Docker gate
//! (MON-IMPL-47): names, images, state and health from the list, restarts
//! and out-of-memory kills from the event stream. `containers.list` answers
//! from this table; resource use still comes from cgroups by id.
//!
//! One thread lists every [`REFRESH`] and follows container events between
//! two lists, from the last event it saw, so a re-attach neither misses nor
//! counts an event twice. Reads are bounded: the list at [`MAX_LIST_BYTES`],
//! an event line at [`MAX_EVENT_LINE`], the table at [`MAX_CONTAINERS`].

use std::collections::{BTreeMap, VecDeque};
use std::io::{self, BufRead, BufReader, Read};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use senvakara_monitor_core::logline::Timestamp;
use senvakara_monitor_core::protocol::{
    ContainerEntry, ContainersAnswer, GateState, MAX_CONTAINERS,
};
use serde::Deserialize;

use crate::clock::Clock;
use crate::gate::client::{self, events_target, read_body, GateConnect, LIST_TARGET};
use crate::gate::GateError;

/// Between two lists; also the longest wait for an event.
pub const REFRESH: Duration = Duration::from_secs(60);

/// Largest list answer read.
const MAX_LIST_BYTES: usize = 8 * 1024 * 1024;

/// Longest event line read.
const MAX_EVENT_LINE: usize = 64 * 1024;

/// The window of `restarts_15m`.
const RESTART_WINDOW_SECS: i64 = 15 * 60;

/// Restarts kept per container: enough for any alert on the window.
const MAX_RESTARTS_KEPT: usize = 64;

/// One container of `GET /containers/json`.
#[derive(Debug, Deserialize)]
struct Listed {
    #[serde(rename = "Id")]
    id: String,
    #[serde(rename = "Names", default)]
    names: Vec<String>,
    #[serde(rename = "Image", default)]
    image: String,
    #[serde(rename = "State", default)]
    state: String,
    #[serde(rename = "Status", default)]
    status: String,
    #[serde(rename = "Created", default)]
    created: i64,
}

/// One message of `GET /events`.
#[derive(Debug, Deserialize)]
struct Event {
    #[serde(rename = "Type", default)]
    kind: String,
    #[serde(rename = "Action", default)]
    action: String,
    #[serde(rename = "Actor", default)]
    actor: Actor,
    #[serde(rename = "timeNano", default)]
    time_nano: i64,
}

#[derive(Debug, Default, Deserialize)]
struct Actor {
    #[serde(rename = "ID", default)]
    id: String,
}

#[derive(Debug, Default)]
struct Seen {
    entry: Option<ContainerEntry>,
    died: bool,
    restarts: VecDeque<i64>,
    health: Option<String>,
    ooms: u32,
}

#[derive(Debug)]
struct Table {
    gate: GateState,
    detail: String,
    containers: BTreeMap<String, Seen>,
    /// `timeNano` of the last event applied.
    last_event: Option<i64>,
}

/// The container table, shared with the protocol server.
pub struct ContainerWatch {
    table: Mutex<Table>,
    clock: Arc<dyn Clock>,
    stop: AtomicBool,
}

impl ContainerWatch {
    pub fn new(clock: Arc<dyn Clock>) -> Self {
        Self {
            table: Mutex::new(Table {
                gate: GateState::Starting,
                detail: String::new(),
                containers: BTreeMap::new(),
                last_event: None,
            }),
            clock,
            stop: AtomicBool::new(false),
        }
    }

    /// Lists and follows until [`ContainerWatch::stop`]; a gate that is
    /// absent or failing is asked again after [`REFRESH`].
    pub fn run(&self, gate: &dyn GateConnect) {
        while !self.stopped() {
            if self.refresh(gate) {
                self.follow_events(gate, Instant::now() + REFRESH);
            } else {
                std::thread::sleep(REFRESH);
            }
        }
    }

    pub fn stop(&self) {
        self.stop.store(true, Ordering::SeqCst);
    }

    fn stopped(&self) -> bool {
        self.stop.load(Ordering::SeqCst)
    }

    /// The answer to `containers.list`.
    pub fn answer(&self) -> ContainersAnswer {
        let table = self.table.lock().unwrap();
        let now = self.clock.now();
        let mut containers: Vec<ContainerEntry> = table
            .containers
            .values()
            .filter_map(|seen| {
                let mut entry = seen.entry.clone()?;
                entry.health = seen.health.clone();
                entry.oom_events = seen.ooms;
                entry.restarts_15m = seen
                    .restarts
                    .iter()
                    .filter(|at| now - **at < RESTART_WINDOW_SECS)
                    .count() as u32;
                Some(entry)
            })
            .collect();
        containers.sort_by(|a, b| a.name.cmp(&b.name).then_with(|| a.id.cmp(&b.id)));
        containers.truncate(MAX_CONTAINERS);
        ContainersAnswer {
            gate: table.gate,
            detail: table.detail.clone(),
            containers,
        }
    }

    /// Reads the list; false when the gate gave none.
    pub fn refresh(&self, gate: &dyn GateConnect) -> bool {
        let listed = client::get(gate, LIST_TARGET, Some(client::HEAD_DEADLINE))
            .and_then(|answer| read_body(answer, MAX_LIST_BYTES))
            .and_then(|body| {
                serde_json::from_slice::<Vec<Listed>>(&body)
                    .map_err(|error| GateError::Io(format!("Docker's list is not JSON: {error}")))
            });
        let mut table = self.table.lock().unwrap();
        let listed = match listed {
            Ok(listed) => listed,
            Err(error) => {
                table.gate = match error {
                    GateError::Absent => GateState::Absent,
                    GateError::Denied(_) => GateState::Denied,
                    _ => GateState::Failed,
                };
                table.detail = error.to_string();
                return false;
            }
        };
        table.gate = GateState::Ok;
        table.detail.clear();
        let mut kept = BTreeMap::new();
        for listed in listed.into_iter().take(MAX_CONTAINERS) {
            if !valid_full_id(&listed.id) {
                continue;
            }
            let mut seen = table.containers.remove(&listed.id).unwrap_or_default();
            let name = listed
                .names
                .first()
                .map_or("", |n| n.trim_start_matches('/'));
            seen.entry = Some(ContainerEntry {
                id: listed.id.clone(),
                name: name.to_string(),
                image: listed.image,
                state: listed.state,
                status: listed.status,
                created: listed.created,
                health: None,
                restarts_15m: 0,
                oom_events: 0,
            });
            kept.insert(listed.id, seen);
        }
        table.containers = kept;
        if table.last_event.is_none() {
            let now = Timestamp::from_unix_secs(self.clock.now()).unwrap_or_default();
            table.last_event = Some(now.unix_nanos());
        }
        true
    }

    /// Applies container events until `until`, the stream's end, a quiet
    /// [`REFRESH`] or a stop.
    pub fn follow_events(&self, gate: &dyn GateConnect, until: Instant) {
        let since = self
            .table
            .lock()
            .unwrap()
            .last_event
            .map(Timestamp::from_unix_nanos);
        let answer = match client::get(gate, &events_target(since), Some(REFRESH)) {
            Ok(answer) => answer,
            Err(error) => {
                let mut table = self.table.lock().unwrap();
                table.gate = GateState::Failed;
                table.detail = error.to_string();
                return;
            }
        };
        let client::Answer {
            body, mut closer, ..
        } = answer;
        let mut lines = BufReader::new(body);
        while !self.stopped() && Instant::now() < until {
            match read_line(&mut lines) {
                Ok(Some(line)) => {
                    if let Ok(event) = serde_json::from_slice::<Event>(&line) {
                        self.apply(&event);
                    }
                }
                Ok(None) | Err(_) => break,
            }
        }
        closer();
    }

    fn apply(&self, event: &Event) {
        let mut table = self.table.lock().unwrap();
        if table.last_event.is_some_and(|last| event.time_nano <= last) {
            return;
        }
        table.last_event = Some(event.time_nano);
        if event.kind != "container" || !valid_full_id(&event.actor.id) {
            return;
        }
        let at = event.time_nano.div_euclid(1_000_000_000);
        let known = table.containers.len();
        let Some(seen) = (match table.containers.get_mut(&event.actor.id) {
            Some(seen) => Some(seen),
            None if known < MAX_CONTAINERS => {
                Some(table.containers.entry(event.actor.id.clone()).or_default())
            }
            None => None,
        }) else {
            return;
        };
        let (action, detail) = match event.action.split_once(':') {
            Some((action, detail)) => (action, Some(detail.trim())),
            None => (event.action.as_str(), None),
        };
        match action {
            "die" | "kill" | "stop" => seen.died = true,
            "start" | "restart" if seen.died => {
                seen.died = false;
                if seen.restarts.len() == MAX_RESTARTS_KEPT {
                    seen.restarts.pop_front();
                }
                seen.restarts.push_back(at);
            }
            "oom" => seen.ooms = seen.ooms.saturating_add(1),
            "health_status" => {
                seen.health = detail
                    .filter(|d| d.len() <= 32 && d.bytes().all(|b| b.is_ascii_lowercase()))
                    .map(str::to_string);
            }
            "destroy" => {
                table.containers.remove(&event.actor.id);
            }
            _ => {}
        }
    }
}

/// 64 lowercase hex digits.
fn valid_full_id(id: &str) -> bool {
    id.len() == 64
        && id
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// One line of at most [`MAX_EVENT_LINE`] bytes, without its newline;
/// `None` at the end. A longer line is an error.
fn read_line(reader: &mut impl BufRead) -> io::Result<Option<Vec<u8>>> {
    let mut line = Vec::new();
    let read = reader
        .take(MAX_EVENT_LINE as u64 + 1)
        .read_until(b'\n', &mut line)?;
    if read == 0 {
        return Ok(None);
    }
    if line.last() == Some(&b'\n') {
        line.pop();
    } else if line.len() > MAX_EVENT_LINE {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "an event is too long",
        ));
    }
    Ok(Some(line))
}

#[cfg(test)]
mod tests;
