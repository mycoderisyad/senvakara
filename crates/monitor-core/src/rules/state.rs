//! The state machine of one rule for one subject (ADR-048, MONITORING.md
//! §6), with its mute and acknowledge.

use super::rule::{Condition, Rule, Value};
use super::{secs_to_ms, RuleId, Severity, SignalName, SubjectId, UnixMs};
use serde::{Deserialize, Serialize};

/// A firing alert.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FiringInfo {
    /// When it started firing.
    pub since_ms: UnixMs,
    /// When a notification about it last went out; `None` while none has,
    /// because it started during a mute.
    pub last_notified_ms: Option<UnixMs>,
    /// The user has seen it: no more reminders until it resolves.
    pub acknowledged: bool,
}

/// Where a rule stands for one subject.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "phase", rename_all = "snake_case")]
pub enum Phase {
    Ok,
    /// The condition holds but not yet for the rule's hold time.
    Pending {
        since_ms: UnixMs,
    },
    Firing(FiringInfo),
    /// Nothing came for the rule's no-data time. `held` keeps an alert that
    /// was firing when the data stopped: silence does not resolve it.
    NoData {
        since_ms: UnixMs,
        held: Option<FiringInfo>,
    },
}

/// The saved state of one rule for one subject. It survives a restart as
/// JSON; [`evaluate`] continues from it exactly.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RuleState {
    pub subject: SubjectId,
    pub phase: Phase,
    /// Version and signal of the rule at the last evaluation, to notice an
    /// edit.
    pub rule_version: Option<u32>,
    pub signal: Option<SignalName>,
    /// First evaluation; silence before any observation counts from here.
    pub tracking_since_ms: Option<UnixMs>,
    /// Time of the last observation that could be judged.
    pub last_seen_ms: Option<UnixMs>,
    /// That observation, the baseline of [`Condition::Changed`].
    pub last_value: Option<Value>,
    /// The `now` of the last evaluation, to notice a clock going backwards.
    pub last_evaluated_ms: Option<UnixMs>,
    /// A timed mute of this subject only.
    pub muted_until_ms: Option<UnixMs>,
}

impl RuleState {
    /// The state of a rule that has never been evaluated for `subject`.
    pub fn new(subject: SubjectId) -> Self {
        Self {
            subject,
            phase: Phase::Ok,
            rule_version: None,
            signal: None,
            tracking_since_ms: None,
            last_seen_ms: None,
            last_value: None,
            last_evaluated_ms: None,
            muted_until_ms: None,
        }
    }

    /// Mutes this subject until `until`. The state keeps moving; only the
    /// notifications stop.
    pub fn mute_until(&mut self, until: UnixMs) {
        self.muted_until_ms = Some(until);
    }

    pub fn unmute(&mut self) {
        self.muted_until_ms = None;
    }

    /// Acknowledges the alert, firing or held through No data: reminders
    /// stop until it resolves, the resolve itself is still told. Returns
    /// false when nothing is firing.
    pub fn acknowledge(&mut self) -> bool {
        match &mut self.phase {
            Phase::Firing(info)
            | Phase::NoData {
                held: Some(info), ..
            } => {
                info.acknowledged = true;
                true
            }
            _ => false,
        }
    }

    /// Whether an alert is open: firing, or held through No data.
    pub fn is_firing(&self) -> bool {
        matches!(
            self.phase,
            Phase::Firing(_) | Phase::NoData { held: Some(_), .. }
        )
    }
}

/// What happened to a rule at one evaluation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TransitionKind {
    StartedFiring,
    Resolved,
    /// A reminder of an alert that is still firing.
    RepeatDue,
    NoDataStarted,
    NoDataEnded,
}

/// One event of the state machine. Every transition is recorded for the
/// history and the inbox; `notify` says whether it becomes a desktop
/// notification (false while muted, for a no-data end, for the end of an
/// event, and when a disabled or re-pointed rule closes its alert).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Transition {
    pub rule: RuleId,
    pub subject: SubjectId,
    pub kind: TransitionKind,
    pub at_ms: UnixMs,
    pub severity: Severity,
    /// The observation that caused it, when there was one.
    pub value: Option<Value>,
    pub notify: bool,
}

/// Result of [`evaluate`].
#[derive(Debug, Clone, PartialEq)]
pub struct Evaluation {
    pub state: RuleState,
    pub transitions: Vec<Transition>,
}

/// What the observation (or its absence) says about the condition.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Verdict {
    Met,
    NotMet,
    /// No new evidence, and not silent long enough for No data.
    Unknown,
    /// Silent for the rule's no-data time.
    Silent,
}

/// Evaluates `rule` for the subject of `previous` at `now`, with what was
/// observed since the last evaluation (`None` when nothing was). Call it on
/// every observation and on a regular tick, so silence is noticed.
///
/// Decisions:
/// - **Missing observation.** No observation, or one the condition cannot
///   judge (a word for a numeric rule, NaN), is no evidence: Pending waits
///   for a real observation before it fires, and Firing stays Firing.
///   After `no_data_secs` of silence the rule enters No data; an alert that
///   was firing is held there and resolves only when an observation shows
///   the condition no longer holds. Reminders pause during No data.
/// - **Clock going backwards.** When `now` is earlier than the previous
///   evaluation, the times kept in the state are pulled back to `now`:
///   Pending starts its hold again and the reminder interval counts from
///   `now`, so a jump never fires, repeats or resolves anything by itself.
///   A jump forward is taken as time that passed.
/// - **Rule edited** (`version` changed). A Pending rule starts its hold
///   again under the new definition. A firing alert stays firing and is
///   judged by the new condition at the next observation, so an edit can
///   resolve it but never fires it twice; a new severity applies from the
///   next notification. A new signal or a disabled rule closes the alert
///   with a Resolved that does not notify, and starts again from OK.
/// - **Mute.** A rule-wide or subject mute keeps the state moving and
///   records every transition with `notify` false; reminders are not
///   produced at all. When the mute ends and the alert still fires, the
///   next evaluation reminds at once if the alert was never told (it began
///   during the mute) or its reminder came due meanwhile.
/// - **Acknowledge** stops reminders until the alert resolves.
/// - **Events** ([`Condition::Changed`]) ignore the hold, fire again on each
///   further change while firing, and resolve without a notification.
pub fn evaluate(
    rule: &Rule,
    previous: &RuleState,
    observation: Option<&Value>,
    now: UnixMs,
) -> Evaluation {
    let mut step = Step {
        rule,
        now,
        state: previous.clone(),
        transitions: Vec::new(),
        value: None,
    };
    step.run(observation);
    Evaluation {
        state: step.state,
        transitions: step.transitions,
    }
}

struct Step<'a> {
    rule: &'a Rule,
    now: UnixMs,
    state: RuleState,
    transitions: Vec<Transition>,
    /// The observation, once it is known to be judgeable.
    value: Option<Value>,
}

impl Step<'_> {
    fn run(&mut self, observation: Option<&Value>) {
        let now = self.now;
        self.state.tracking_since_ms.get_or_insert(now);
        if self.state.last_evaluated_ms.is_some_and(|last| now < last) {
            self.rebase();
        }
        if !self.rule.enabled {
            self.retire();
        } else {
            if self
                .state
                .signal
                .as_ref()
                .is_some_and(|s| *s != self.rule.signal)
            {
                self.retire();
            } else if self
                .state
                .rule_version
                .is_some_and(|v| v != self.rule.version)
            {
                if let Phase::Pending { since_ms } = &mut self.state.phase {
                    *since_ms = now;
                }
            }
            let verdict = self.verdict(observation);
            self.advance(verdict);
            self.remind();
        }
        if self.state.muted_until_ms.is_some_and(|until| until <= now) {
            self.state.muted_until_ms = None;
        }
        self.state.last_evaluated_ms = Some(now);
        self.state.rule_version = Some(self.rule.version);
        self.state.signal = Some(self.rule.signal.clone());
    }

    /// Pulls every kept time back to `now` after the clock went backwards.
    fn rebase(&mut self) {
        let now = self.now;
        let state = &mut self.state;
        for time in [&mut state.tracking_since_ms, &mut state.last_seen_ms]
            .into_iter()
            .flatten()
        {
            *time = (*time).min(now);
        }
        let clamp = |info: &mut FiringInfo| {
            info.since_ms = info.since_ms.min(now);
            if let Some(told) = &mut info.last_notified_ms {
                *told = (*told).min(now);
            }
        };
        match &mut state.phase {
            Phase::Ok => {}
            // The hold must be seen again on the new clock.
            Phase::Pending { since_ms } => *since_ms = now,
            Phase::Firing(info) => clamp(info),
            Phase::NoData { since_ms, held } => {
                *since_ms = (*since_ms).min(now);
                if let Some(info) = held {
                    clamp(info);
                }
            }
        }
    }

    /// Closes an open alert quietly and starts again from OK, for a disabled
    /// rule or one that now watches another signal.
    fn retire(&mut self) {
        if self.state.is_firing() {
            self.emit(TransitionKind::Resolved, false);
        }
        self.state.phase = Phase::Ok;
        self.state.last_value = None;
        self.state.last_seen_ms = None;
        self.state.tracking_since_ms = Some(self.now);
    }

    fn verdict(&mut self, observation: Option<&Value>) -> Verdict {
        let previous = self.state.last_value.as_ref();
        if let Some(value) = observation {
            if let Some(met) = self.rule.condition.check(value, previous) {
                self.value = Some(value.clone());
                self.state.last_seen_ms = Some(self.now);
                self.state.last_value = Some(value.clone());
                return if met { Verdict::Met } else { Verdict::NotMet };
            }
        }
        let silent_since = self
            .state
            .last_seen_ms
            .or(self.state.tracking_since_ms)
            .unwrap_or(self.now);
        let silence = self.now.saturating_sub(silent_since);
        match (&self.rule.condition, self.rule.no_data_secs) {
            (Condition::NoDataFor { secs }, _) if silence >= secs_to_ms(*secs) => Verdict::Met,
            (Condition::NoDataFor { .. }, _) => Verdict::Unknown,
            (_, Some(secs)) if silence >= secs_to_ms(secs) => Verdict::Silent,
            _ => Verdict::Unknown,
        }
    }

    fn advance(&mut self, verdict: Verdict) {
        let now = self.now;
        let phase = std::mem::replace(&mut self.state.phase, Phase::Ok);
        self.state.phase = match (phase, verdict) {
            (Phase::Ok, Verdict::Met) => self.condition_began(),
            (Phase::Ok | Phase::Pending { .. }, Verdict::NotMet) => Phase::Ok,
            (Phase::Ok | Phase::Pending { .. }, Verdict::Silent) => {
                self.emit(TransitionKind::NoDataStarted, !self.muted());
                Phase::NoData {
                    since_ms: now,
                    held: None,
                }
            }
            (Phase::Pending { since_ms }, Verdict::Met) => {
                if now.saturating_sub(since_ms) >= secs_to_ms(self.rule.hold_secs) {
                    self.fire()
                } else {
                    Phase::Pending { since_ms }
                }
            }
            (Phase::Firing(_), Verdict::Met) if self.rule.condition.is_event() => self.fire(),
            (Phase::Firing(_), Verdict::NotMet) => {
                self.resolve();
                Phase::Ok
            }
            (Phase::Firing(info), Verdict::Silent) => {
                self.emit(TransitionKind::NoDataStarted, !self.muted());
                Phase::NoData {
                    since_ms: now,
                    held: Some(info),
                }
            }
            (Phase::NoData { held, .. }, Verdict::Met) => {
                self.emit(TransitionKind::NoDataEnded, false);
                match held {
                    Some(info) => Phase::Firing(info),
                    None => self.condition_began(),
                }
            }
            (Phase::NoData { held, .. }, Verdict::NotMet) => {
                self.emit(TransitionKind::NoDataEnded, false);
                if held.is_some() {
                    self.resolve();
                }
                Phase::Ok
            }
            (phase, _) => phase,
        };
    }

    /// The condition holds for the first time: wait for the hold, or fire.
    fn condition_began(&mut self) -> Phase {
        if self.rule.hold_secs == 0 || self.rule.condition.is_event() {
            self.fire()
        } else {
            Phase::Pending { since_ms: self.now }
        }
    }

    fn fire(&mut self) -> Phase {
        let notify = !self.muted();
        self.emit(TransitionKind::StartedFiring, notify);
        Phase::Firing(FiringInfo {
            since_ms: self.now,
            last_notified_ms: notify.then_some(self.now),
            acknowledged: false,
        })
    }

    fn resolve(&mut self) {
        let notify = !self.muted() && !self.rule.condition.is_event();
        self.emit(TransitionKind::Resolved, notify);
    }

    /// Sends a reminder of a firing alert when one is due and allowed.
    fn remind(&mut self) {
        if self.muted() {
            return;
        }
        let now = self.now;
        let repeat = secs_to_ms(self.rule.repeat_secs);
        let Phase::Firing(info) = &self.state.phase else {
            return;
        };
        if info.acknowledged {
            return;
        }
        let due = match info.last_notified_ms {
            None => true,
            Some(told) => repeat > 0 && now.saturating_sub(told) >= repeat,
        };
        if !due {
            return;
        }
        self.emit(TransitionKind::RepeatDue, true);
        if let Phase::Firing(info) = &mut self.state.phase {
            info.last_notified_ms = Some(now);
        }
    }

    fn muted(&self) -> bool {
        let subject = self
            .state
            .muted_until_ms
            .is_some_and(|until| self.now < until);
        subject || self.rule.is_muted(self.now)
    }

    fn emit(&mut self, kind: TransitionKind, notify: bool) {
        self.transitions.push(Transition {
            rule: self.rule.id.clone(),
            subject: self.state.subject.clone(),
            kind,
            at_ms: self.now,
            severity: self.rule.severity,
            value: self.value.clone(),
            notify,
        });
    }
}
