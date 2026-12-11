//! What the alert engine is fed: live host reads and provider polls,
//! turned into rule signals per subject. The mapping is explicit; a
//! signal no source gives today is never observed and never judged, so it
//! cannot raise a false "No data".
//!
//! | Rule signal          | From                                           |
//! |----------------------|------------------------------------------------|
//! | `disk.used_percent`  | root file system of the host read (`df /`)     |
//! | `cpu.percent`        | host, and each measured component              |
//! | `memory.used`        | host (bytes), and each measured component      |
//! | `load.1m`            | host                                           |
//! | `service.state`      | component measured: `running`; gone: `inactive` (unit, port, process) or `exited` (container, Compose) |
//! | provider signals     | `providers::signals` (deploy, database, CI, Dependabot) |
//!
//! A read that failed makes the signals it would have given silent (the
//! rules count toward No data); a host skipped because it would need the
//! user is neither observed nor silent.

use std::collections::{HashMap, HashSet};

use senvakara_monitor_core::rules::Value;
use senvakara_storage::ComponentRecord;

use crate::monitoring::providers::signals::{self, Reading};
use crate::monitoring::providers::Ctx;
use crate::monitoring::views::{ComponentUse, LiveEvent, UseState};

pub(crate) const HOST_SIGNALS: &[&str] =
    &["disk.used_percent", "cpu.percent", "memory.used", "load.1m"];
pub(crate) const COMPONENT_SIGNALS: &[&str] = &["service.state", "cpu.percent", "memory.used"];

type Key = (String, String);

/// What one round of the engine saw.
#[derive(Debug, Default, Clone, PartialEq)]
pub(crate) struct Round {
    pub now_ms: i64,
    pub observed: HashMap<Key, Value>,
    /// Signals a source would have given but could not this time.
    pub silent: HashSet<Key>,
    /// What "jump to cause" opens for an observation (a deployment id).
    pub details: HashMap<Key, String>,
    /// Hosts read again after a failure: their alerts are summed up.
    pub reconnected: bool,
    /// Rules a host's agent evaluates: the desktop leaves them alone.
    pub skip: HashSet<String>,
}

impl Round {
    pub(crate) fn new(now_ms: i64) -> Round {
        Round {
            now_ms,
            ..Round::default()
        }
    }

    pub(crate) fn observe(&mut self, subject: &str, signal: &str, value: Value) {
        let key = (subject.to_string(), signal.to_string());
        self.silent.remove(&key);
        self.observed.insert(key, value);
    }

    pub(crate) fn silence(&mut self, subject: &str, signal: &str) {
        let key = (subject.to_string(), signal.to_string());
        if !self.observed.contains_key(&key) {
            self.silent.insert(key);
        }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.observed.is_empty() && self.silent.is_empty()
    }
}

/// The state word of a component's newest read, or `None` when the read
/// says nothing about it.
fn state_word(component: &ComponentUse, kind: Option<&str>) -> Option<&'static str> {
    match component.state {
        UseState::Measured => Some("running"),
        UseState::Gone => Some(match kind {
            Some("service.container" | "service.compose") => "exited",
            _ => "inactive",
        }),
        UseState::NotSupported | UseState::Unavailable | UseState::NotMeasured => None,
    }
}

/// Adds one live event to `round`. `kinds` gives each component's kind,
/// `on_host` the components each host carries.
pub(crate) fn from_live(
    event: &LiveEvent,
    kinds: &HashMap<String, String>,
    on_host: &HashMap<String, Vec<String>>,
    round: &mut Round,
) {
    match event {
        LiveEvent::Read {
            host_id,
            metrics,
            components,
        } => {
            if metrics.disk_total > 0 {
                let used = metrics.disk_used as f64 * 100.0 / metrics.disk_total as f64;
                round.observe(host_id, "disk.used_percent", Value::Number(used));
            }
            if let Some(cpu) = metrics.cpu_percent {
                round.observe(host_id, "cpu.percent", Value::Number(cpu));
            }
            if metrics.mem_total > 0 {
                round.observe(
                    host_id,
                    "memory.used",
                    Value::Number(metrics.mem_used as f64),
                );
            }
            if let Some(load) = metrics.load1 {
                round.observe(host_id, "load.1m", Value::Number(load));
            }
            for component in components {
                let id = &component.component_id;
                let kind = kinds.get(id).map(String::as_str);
                match state_word(component, kind) {
                    Some(word) => round.observe(id, "service.state", Value::Text(word.into())),
                    None if component.state == UseState::Unavailable => {
                        round.silence(id, "service.state")
                    }
                    None => {}
                }
                if let Some(cpu) = component.cpu_percent {
                    round.observe(id, "cpu.percent", Value::Number(cpu));
                }
                if let Some(memory) = component.memory_bytes {
                    round.observe(id, "memory.used", Value::Number(memory as f64));
                }
            }
        }
        LiveEvent::Failed { host_id, .. } => {
            for signal in HOST_SIGNALS {
                round.silence(host_id, signal);
            }
            for component in on_host.get(host_id).into_iter().flatten() {
                for signal in COMPONENT_SIGNALS {
                    round.silence(component, signal);
                }
            }
        }
        LiveEvent::Skipped { .. } => {}
    }
}

/// Polls the provider signals that `needed` asks for, for each of
/// `components`; a needed signal without a value is silent.
pub(crate) fn from_providers(
    ctx: &Ctx<'_>,
    components: &[ComponentRecord],
    needed: &HashSet<Key>,
    round: &mut Round,
) {
    for component in components {
        let wants = |signal: &str| needed.contains(&(component.id.clone(), signal.to_string()));
        let readings = signals::read(ctx, component, &wants);
        for signal in signals::offered(&component.locator) {
            if !wants(signal) {
                continue;
            }
            match readings.iter().find(|r| r.signal == *signal) {
                Some(Reading { value, detail, .. }) => {
                    round.observe(&component.id, signal, value.clone());
                    if let Some(detail) = detail {
                        round
                            .details
                            .insert((component.id.clone(), signal.to_string()), detail.clone());
                    }
                }
                None => round.silence(&component.id, signal),
            }
        }
    }
}
