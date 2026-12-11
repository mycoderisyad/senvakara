//! Alert rules evaluated on the host (MON-IMPL-37, ADR-048).
//!
//! The desktop pushes the rule set of the host (`rules.put`). Collectors
//! post what they observe on the [`Board`]; after every tick [`Rules::
//! evaluate`] runs the state machine of `monitor_core::rules` for each rule
//! and each subject that reports its signal, and writes every transition as
//! an event (`alert.started_firing`, ...) in the same transaction as the
//! state that follows it. So a rule fires while no desktop is connected,
//! and the desktop reads the event once, by cursor, at its next connection
//! (`events.since`).
//!
//! Decisions:
//! - Only rules whose signal this agent feeds ([`fed`]) are evaluated; the
//!   others are kept and reported `unsupported`, for the desktop or the hub
//!   to evaluate.
//! - A rule covers the subjects of its `HostRule::subjects`, or every
//!   subject that reports the signal. An observation is given to the state
//!   machine once; ticks without a new one count as silence.
//! - States are saved when they change in substance (phase, mute, rule
//!   version, the baseline of an event rule) and otherwise every five
//!   minutes, so a restart continues where the agent stopped without a
//!   write per tick.
//! - Transitions that could not be written are kept (at most
//!   [`MAX_UNSENT`]) and written with the next evaluation.
//! - Locks are taken book first, then store.

mod board;

pub use board::{Board, MAX_OBSERVED};

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};

use senvakara_monitor_core::access::SIGNAL_SERVER_ERROR_PERCENT;
use senvakara_monitor_core::model::Signal;
use senvakara_monitor_core::protocol::{
    HostRule, RuleStateEntry, RuleSummary, RulesGetAnswer, RulesPutAnswer, MAX_HOST_RULES,
    MAX_RULE_SUBJECTS,
};
use senvakara_monitor_core::rules::{
    evaluate, RuleId, RuleState, SubjectId, Transition, TransitionKind, UnixMs,
};
use senvakara_monitor_core::security::SIGNAL_FAILED_LOGINS_5M;
use serde_json::Value as Json;

use crate::store::Store;

/// Signal of the busiest memory stall share, `some avg60` of
/// `/proc/pressure/memory`, subject `host`.
pub const MEMORY_PRESSURE: &str = "host.memory_pressure_percent";

/// Signal of the used share of a filesystem, subject `disk:<device>`.
pub const DISK_USED_PERCENT: &str = "host.disk_used_percent";

/// Most rule states kept: at about 300 bytes of JSON each, `rules.get`
/// stays well under one frame.
pub const MAX_STATES: usize = 2000;

/// Most transitions kept while the store cannot take them.
pub const MAX_UNSENT: usize = 1000;

/// Longest rule id accepted.
const MAX_RULE_ID: usize = 128;

/// A state unchanged in substance is saved this often.
const SAVE_EVERY_MS: i64 = 5 * 60 * 1000;

/// Whether this agent observes `signal`: the series signals of its
/// collectors, the host signals of the default rules it can judge, and the
/// gauges of its log followers (MON-IMPL-36).
pub fn fed(signal: &str) -> bool {
    Signal::parse(signal).is_some()
        || [
            MEMORY_PRESSURE,
            DISK_USED_PERCENT,
            SIGNAL_SERVER_ERROR_PERCENT,
            SIGNAL_FAILED_LOGINS_5M,
        ]
        .contains(&signal)
}

/// Why a rule request was refused.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RulesError {
    #[error("version {offered} is older than the stored rule set {stored}")]
    Older { offered: u64, stored: u64 },
    #[error("{0}")]
    Invalid(String),
    #[error("no rule {0}")]
    UnknownRule(String),
    #[error("the store failed: {0}")]
    Store(String),
}

/// The state of one rule for one subject and its bookkeeping.
#[derive(Debug, Clone)]
struct Kept {
    state: RuleState,
    /// The state as last saved and when.
    saved: Option<(RuleState, UnixMs)>,
    /// Time of the newest observation already given to the machine.
    consumed_ms: Option<UnixMs>,
}

impl Kept {
    fn new(state: RuleState) -> Self {
        Self {
            state,
            saved: None,
            consumed_ms: None,
        }
    }

    fn needs_save(&self, event_rule: bool, now: UnixMs) -> bool {
        match &self.saved {
            None => true,
            Some((saved, at)) => {
                now.saturating_sub(*at) >= SAVE_EVERY_MS
                    || substance(saved, event_rule) != substance(&self.state, event_rule)
            }
        }
    }
}

/// The parts of a state that must survive a restart at once.
fn substance(state: &RuleState, event_rule: bool) -> RuleState {
    let mut state = state.clone();
    state.last_evaluated_ms = None;
    state.last_seen_ms = None;
    if !event_rule {
        state.last_value = None;
    }
    state
}

type Key = (String, String);

#[derive(Debug, Default)]
struct Book {
    version: u64,
    rules: Vec<HostRule>,
    states: BTreeMap<Key, Kept>,
    /// `(ts, kind, body)` of transitions not yet written.
    unsent: Vec<(i64, String, Json)>,
}

/// The rules of this host and their states.
pub struct Rules {
    book: Mutex<Book>,
    board: Arc<Board>,
}

impl Rules {
    /// Loads the rule set and states saved in `store`. A saved rule set or
    /// state that does not parse (a newer agent wrote it) is skipped.
    pub fn load(store: &Store, board: Arc<Board>) -> Result<Self, String> {
        let stored = store.load_rules().map_err(|e| e.to_string())?;
        let mut book = Book::default();
        if let Some((version, body)) = stored.set {
            if let Ok(rules) = serde_json::from_str::<Vec<HostRule>>(&body) {
                book.version = version;
                book.rules = rules;
            }
        }
        for (rule, subject, json) in stored.states {
            if let Ok(state) = serde_json::from_str::<RuleState>(&json) {
                let mut kept = Kept::new(state.clone());
                kept.saved = Some((state, UnixMs::MIN));
                book.states.insert((rule, subject), kept);
            }
        }
        Ok(Self {
            book: Mutex::new(book),
            board,
        })
    }

    pub fn board(&self) -> &Arc<Board> {
        &self.board
    }

    /// Replaces the rule set. States of rules that are gone, or of
    /// subjects a rule no longer covers, are deleted without an event.
    pub fn put(
        &self,
        store: &Mutex<Store>,
        version: u64,
        rules: Vec<HostRule>,
    ) -> Result<RulesPutAnswer, RulesError> {
        check(&rules)?;
        let mut book = self.book.lock().unwrap();
        if version < book.version {
            return Err(RulesError::Older {
                offered: version,
                stored: book.version,
            });
        }
        let drop: Vec<Key> = book
            .states
            .keys()
            .filter(|(rule, subject)| {
                !rules
                    .iter()
                    .any(|r| r.rule.id.as_str() == rule && covers(r, subject))
            })
            .cloned()
            .collect();
        let body = serde_json::to_string(&rules).map_err(|e| RulesError::Store(e.to_string()))?;
        store
            .lock()
            .unwrap()
            .save_rule_set(version, &body, &drop)
            .map_err(|e| RulesError::Store(e.to_string()))?;
        for key in &drop {
            book.states.remove(key);
        }
        let unsupported = rules
            .iter()
            .filter(|r| !fed(r.rule.signal.as_str()))
            .map(|r| r.rule.id.clone())
            .collect();
        let count = rules.len() as u32;
        book.version = version;
        book.rules = rules;
        Ok(RulesPutAnswer {
            version,
            rules: count,
            unsupported,
        })
    }

    /// The rule set and every state, for `rules.get`.
    pub fn get(&self) -> RulesGetAnswer {
        let book = self.book.lock().unwrap();
        RulesGetAnswer {
            version: book.version,
            rules: book
                .rules
                .iter()
                .map(|r| RuleSummary {
                    id: r.rule.id.clone(),
                    version: r.rule.version,
                    signal: r.rule.signal.clone(),
                    enabled: r.rule.enabled,
                    supported: fed(r.rule.signal.as_str()),
                    muted_until_ms: r.rule.muted_until_ms,
                })
                .collect(),
            states: book
                .states
                .iter()
                .map(|((rule, _), kept)| RuleStateEntry {
                    rule: RuleId::new(rule.clone()),
                    state: kept.state.clone(),
                })
                .collect(),
        }
    }

    /// Acknowledges the open alert of `rule` for `subject`, or for every
    /// subject. Returns how many alerts it acknowledged.
    pub fn acknowledge(
        &self,
        store: &Mutex<Store>,
        rule: &RuleId,
        subject: Option<&SubjectId>,
        now: UnixMs,
    ) -> Result<u32, RulesError> {
        let mut book = self.book.lock().unwrap();
        find(&book, rule)?;
        let mut changed = Vec::new();
        for ((id, name), kept) in book.states.iter_mut() {
            let wanted = id == rule.as_str() && subject.is_none_or(|s| s.as_str() == name);
            if wanted && kept.state.acknowledge() {
                changed.push((id.clone(), name.clone()));
            }
        }
        save_states(&mut book, store, &changed, now)?;
        Ok(changed.len() as u32)
    }

    /// Mutes `rule` for `subject` until `until` (`None` unmutes), or the
    /// whole rule when `subject` is absent. Muting a subject that has no
    /// state yet starts one, so a mute can come before the first value.
    pub fn mute(
        &self,
        store: &Mutex<Store>,
        rule: &RuleId,
        subject: Option<&SubjectId>,
        until: Option<UnixMs>,
        now: UnixMs,
    ) -> Result<u32, RulesError> {
        let mut book = self.book.lock().unwrap();
        let index = find(&book, rule)?;
        let Some(subject) = subject else {
            book.rules[index].rule.muted_until_ms = until;
            let body =
                serde_json::to_string(&book.rules).map_err(|e| RulesError::Store(e.to_string()))?;
            store
                .lock()
                .unwrap()
                .save_rule_set(book.version, &body, &[])
                .map_err(|e| RulesError::Store(e.to_string()))?;
            return Ok(1);
        };
        if !covers(&book.rules[index], subject.as_str()) {
            return Err(RulesError::Invalid(format!(
                "rule {rule} does not cover {subject}"
            )));
        }
        let key = (rule.to_string(), subject.to_string());
        if !book.states.contains_key(&key) && book.states.len() >= MAX_STATES {
            return Err(RulesError::Invalid(format!(
                "this host keeps at most {MAX_STATES} rule states"
            )));
        }
        let kept = book
            .states
            .entry(key.clone())
            .or_insert_with(|| Kept::new(RuleState::new(subject.clone())));
        match until {
            Some(until) => kept.state.mute_until(until),
            None => kept.state.unmute(),
        }
        save_states(&mut book, store, &[key], now)?;
        Ok(1)
    }

    /// Evaluates every fed rule for every subject it covers at `now` and
    /// writes the transitions and changed states. Returns the transitions.
    pub fn evaluate(&self, store: &Mutex<Store>, now: UnixMs) -> Result<Vec<Transition>, String> {
        let mut book = self.book.lock().unwrap();
        let Book {
            rules,
            states,
            unsent,
            ..
        } = &mut *book;
        let mut all = Vec::new();
        let mut writes = Vec::new();
        for host_rule in rules.iter() {
            let rule = &host_rule.rule;
            if !fed(rule.signal.as_str()) {
                continue;
            }
            let observed = self.board.of_signal(rule.signal.as_str());
            let id = rule.id.as_str();
            let mut subjects: BTreeSet<String> = observed
                .keys()
                .filter(|subject| covers(host_rule, subject))
                .cloned()
                .collect();
            subjects.extend(
                states
                    .range((id.to_string(), String::new())..)
                    .take_while(|((rule, _), _)| rule == id)
                    .map(|((_, subject), _)| subject.clone()),
            );
            for subject in subjects {
                let key = (id.to_string(), subject.clone());
                if !states.contains_key(&key) && states.len() >= MAX_STATES {
                    continue;
                }
                let kept = states
                    .entry(key.clone())
                    .or_insert_with(|| Kept::new(RuleState::new(SubjectId::new(subject.clone()))));
                let fresh = observed
                    .get(&subject)
                    .filter(|(at, _)| kept.consumed_ms.is_none_or(|seen| *at > seen));
                if let Some((at, _)) = fresh {
                    kept.consumed_ms = Some(*at);
                }
                let step = evaluate(rule, &kept.state, fresh.map(|(_, value)| value), now);
                kept.state = step.state;
                if kept.needs_save(rule.condition.is_event(), now) {
                    writes.push(key);
                }
                all.extend(step.transitions);
            }
        }
        for transition in &all {
            if unsent.len() < MAX_UNSENT {
                unsent.push(event_of(transition));
            }
        }
        save_states(&mut book, store, &writes, now).map_err(|e| e.to_string())?;
        Ok(all)
    }
}

/// Writes the states `keys` and every unsent transition in one
/// transaction, and marks them saved.
fn save_states(
    book: &mut Book,
    store: &Mutex<Store>,
    keys: &[Key],
    now: UnixMs,
) -> Result<(), RulesError> {
    if keys.is_empty() && book.unsent.is_empty() {
        return Ok(());
    }
    let mut rows = Vec::with_capacity(keys.len());
    for key in keys {
        if let Some(kept) = book.states.get(key) {
            let json =
                serde_json::to_string(&kept.state).map_err(|e| RulesError::Store(e.to_string()))?;
            rows.push((key.0.clone(), key.1.clone(), json));
        }
    }
    store
        .lock()
        .unwrap()
        .commit_rules(&rows, &book.unsent)
        .map_err(|e| RulesError::Store(e.to_string()))?;
    book.unsent.clear();
    for key in keys {
        if let Some(kept) = book.states.get_mut(key) {
            kept.saved = Some((kept.state.clone(), now));
        }
    }
    Ok(())
}

fn find(book: &Book, rule: &RuleId) -> Result<usize, RulesError> {
    book.rules
        .iter()
        .position(|r| r.rule.id == *rule)
        .ok_or_else(|| RulesError::UnknownRule(rule.to_string()))
}

fn covers(rule: &HostRule, subject: &str) -> bool {
    rule.subjects
        .as_ref()
        .is_none_or(|list| list.iter().any(|s| s.as_str() == subject))
}

/// Refuses a rule set the agent should not keep.
fn check(rules: &[HostRule]) -> Result<(), RulesError> {
    if rules.len() > MAX_HOST_RULES {
        return Err(RulesError::Invalid(format!(
            "{} rules; a host keeps at most {MAX_HOST_RULES}",
            rules.len()
        )));
    }
    let mut ids = BTreeSet::new();
    for host_rule in rules {
        let id = host_rule.rule.id.as_str();
        if id.is_empty() || id.len() > MAX_RULE_ID {
            return Err(RulesError::Invalid(format!(
                "rule id {id:?} must have 1 to {MAX_RULE_ID} bytes"
            )));
        }
        if !ids.insert(id) {
            return Err(RulesError::Invalid(format!("rule {id} is listed twice")));
        }
        if host_rule
            .subjects
            .as_ref()
            .is_some_and(|list| list.len() > MAX_RULE_SUBJECTS)
        {
            return Err(RulesError::Invalid(format!(
                "rule {id} names more than {MAX_RULE_SUBJECTS} subjects"
            )));
        }
    }
    Ok(())
}

/// The event of a transition: kind `alert.<transition>`, the transition as
/// its body, at its time in seconds.
fn event_of(transition: &Transition) -> (i64, String, Json) {
    let kind = match transition.kind {
        TransitionKind::StartedFiring => "alert.started_firing",
        TransitionKind::Resolved => "alert.resolved",
        TransitionKind::RepeatDue => "alert.repeat_due",
        TransitionKind::NoDataStarted => "alert.no_data_started",
        TransitionKind::NoDataEnded => "alert.no_data_ended",
    };
    let body = serde_json::to_value(transition).unwrap_or(Json::Null);
    (transition.at_ms.div_euclid(1000), kind.to_string(), body)
}

#[cfg(test)]
mod tests;
