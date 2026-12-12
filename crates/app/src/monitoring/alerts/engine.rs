//! The alert engine: each round of observations goes through
//! `rules::evaluate` for every rule whose signal was seen (or went silent),
//! the new state is saved, transitions are folded into the inbox, and the
//! UI sink and the notifier hear about them.
//!
//! Rounds come from every live host read (the scheduler's observer) and
//! from provider polls. One round runs at a time.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use senvakara_core::{CoreError, ErrorCode};
use senvakara_monitor_core::model::AppId;
use senvakara_monitor_core::rules::{
    evaluate, fold_inbox, FiringInfo, InboxEntry, Phase, Rule, RuleState, Severity, SubjectId,
    Transition, TransitionKind, INBOX_QUIET_SECS,
};
use senvakara_storage::{ComponentRecord, Db, InboxSave, RuleRow};
use serde::{Deserialize, Serialize};

use super::notify::{notice_kind, notifications, target, AlertNotice, Cause, JumpTarget};
use super::observe::{from_live, from_providers, Round};
use super::rules::{parse, seed_all};
use crate::monitoring::connections::now_ms;
use crate::monitoring::providers::with_ctx;
use crate::monitoring::views::LiveEvent;
use crate::sink::Sink;
use crate::state::{db_err, CmdResult};
use crate::App;

/// Closed entries older than this are deleted at start.
const KEEP_CLOSED_MS: i64 = 30 * 86_400_000;
const PROVIDER_KINDS: &[&str] = &["provider_deployment", "managed_database", "repository"];

/// One transition as the UI hears it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct AlertEvent {
    pub app_id: String,
    /// The inbox entry it joined; `None` for a resolve with nothing open.
    pub entry_id: Option<String>,
    pub rule_id: String,
    pub rule_name: String,
    pub subject: String,
    pub kind: TransitionKind,
    pub severity: Severity,
    pub at_ms: i64,
}

/// A stored inbox event: the transition and what it pointed at.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct StoredEvent {
    pub transition: Transition,
    pub detail: Option<String>,
}

/// The engine's state inside `monitoring::Service`.
#[derive(Default)]
pub(crate) struct State {
    pub(crate) notifier: Mutex<Option<Sink<super::Notification>>>,
    pub(crate) events: Mutex<Option<Sink<AlertEvent>>>,
    seeded: AtomicBool,
    /// Set once a round produced a transition; the first batch is summed.
    started: AtomicBool,
    /// Hosts whose last read failed.
    down: Mutex<HashSet<String>>,
    round: Mutex<()>,
}

/// A transition with where it went.
pub(crate) struct Fired {
    pub app_id: String,
    pub entry_id: Option<String>,
    pub rule: Rule,
    pub subject: String,
    pub transition: Transition,
    pub target: JumpTarget,
}

pub(crate) fn severity_word(severity: Severity) -> &'static str {
    match severity {
        Severity::Info => "info",
        Severity::Warning => "warning",
        Severity::Critical => "critical",
    }
}

fn json<T: Serialize>(value: &T) -> CmdResult<String> {
    serde_json::to_string(value).map_err(|error| {
        CoreError::new(
            ErrorCode::InternalError,
            format!("alert data could not be written: {error}"),
        )
    })
}

/// Folds `transition` into the inbox of its app; returns the entry it
/// joined or opened. A start of a subject the inbox already shows firing
/// is not news: the other side of a rule handed between the desktop and an
/// agent announced it, so `transition` stops notifying.
fn fold(
    db: &Db,
    row: &RuleRow,
    rule: &Rule,
    transition: &mut Transition,
    detail: Option<&str>,
) -> CmdResult<(Option<String>, JumpTarget)> {
    let since = transition.at_ms - INBOX_QUIET_SECS as i64 * 1000;
    let stored = db
        .inbox_to_fold(&row.app_id, &row.id, since)
        .map_err(|e| db_err("monitoring", e))?;
    // An entry that cannot be read is left alone.
    let (rows, mut entries): (Vec<_>, Vec<InboxEntry>) = stored
        .iter()
        .filter_map(|r| Some((r, serde_json::from_str(&r.entry_json).ok()?)))
        .unzip();
    if transition.kind == TransitionKind::StartedFiring
        && entries
            .iter()
            .any(|e| e.firing.contains(&transition.subject))
    {
        transition.notify = false;
    }
    let before = entries.clone();
    let app = AppId::new(row.app_id.clone())
        .ok_or_else(|| CoreError::new(ErrorCode::InternalError, "a rule without an app"))?;
    fold_inbox(&mut entries, &app, transition);
    let changed = if entries.len() > before.len() {
        Some(entries.len() - 1)
    } else {
        (0..entries.len()).find(|&i| entries[i] != before[i])
    };
    let cause = |first_ms, last_ms| Cause {
        app_id: &row.app_id,
        component_id: row.component_id.as_deref(),
        host_id: row.host_id.as_deref(),
        signal: rule.signal.as_str(),
        first_ms,
        last_ms,
        detail,
    };
    let Some(index) = changed else {
        let at = transition.at_ms;
        return Ok((None, target(&cause(at, at))));
    };
    let entry = &entries[index];
    let jump = target(&cause(entry.first_ms, entry.last_ms));
    let id = db
        .save_inbox(&InboxSave {
            id: rows.get(index).map(|r| r.id.clone()),
            app_id: row.app_id.clone(),
            rule_id: row.id.clone(),
            rule_name: rule.name.clone(),
            severity: severity_word(entry.severity).into(),
            open: entry.is_open(),
            first_ms: entry.first_ms,
            last_ms: entry.last_ms,
            entry_json: json(entry)?,
            target_json: json(&jump)?,
            reopened: before.get(index).is_some_and(|b| !b.is_open()) && entry.is_open(),
        })
        .map_err(|e| db_err("monitoring", e))?;
    let event = StoredEvent {
        transition: transition.clone(),
        detail: detail.map(str::to_string),
    };
    db.add_inbox_event(&id, transition.at_ms, &json(&event)?)
        .map_err(|e| db_err("monitoring", e))?;
    Ok((Some(id), jump))
}

/// Evaluates every rule `round` has news for, saves the states and folds
/// the transitions into the inbox.
pub(crate) fn evaluate_round(db: &Db, round: &Round) -> CmdResult<Vec<Fired>> {
    let mut states: HashMap<(String, String), RuleState> = HashMap::new();
    for row in db.rule_states().map_err(|e| db_err("monitoring", e))? {
        if let Ok(state) = serde_json::from_str(&row.state_json) {
            states.insert((row.rule_id, row.subject), state);
        }
    }
    let mut fired = Vec::new();
    for row in db.list_rules(None).map_err(|e| db_err("monitoring", e))? {
        if round.skip.contains(&row.id) {
            continue;
        }
        let Ok(rule) = parse(&row) else { continue };
        let Some(subject) = row.component_id.clone().or(row.host_id.clone()) else {
            continue;
        };
        let key = (subject.clone(), rule.signal.as_str().to_string());
        let observation = match round.observed.get(&key) {
            Some(value) => Some(value),
            None if round.silent.contains(&key) => None,
            None => continue,
        };
        let previous = states
            .remove(&(row.id.clone(), subject.clone()))
            .unwrap_or_else(|| RuleState::new(SubjectId::new(&subject)));
        let evaluation = evaluate(&rule, &previous, observation, round.now_ms);
        if evaluation.state != previous {
            db.save_rule_state(&row.id, &subject, &json(&evaluation.state)?)
                .map_err(|e| db_err("monitoring", e))?;
        }
        let detail = round.details.get(&key).map(String::as_str);
        for mut transition in evaluation.transitions {
            let (entry_id, jump) = fold(db, &row, &rule, &mut transition, detail)?;
            fired.push(Fired {
                app_id: row.app_id.clone(),
                entry_id,
                rule: rule.clone(),
                subject: subject.clone(),
                transition,
                target: jump,
            });
        }
    }
    Ok(fired)
}

/// The name of a component or host for a notification; an agent's subject
/// other than the host itself (`<host id>/disk:sda1`) reads as the host's
/// name and that subject.
fn subject_name(db: &Db, subject: &str) -> String {
    if let Some((host, inner)) = subject.split_once('/') {
        if let Ok(h) = db.get_host(host) {
            return format!("{} {inner}", h.display_name);
        }
    }
    db.get_component(subject)
        .map(|c| c.name)
        .or_else(|_| db.get_host(subject).map(|h| h.display_name))
        .unwrap_or_else(|_| subject.to_string())
}

/// The notices of `fired`.
fn notices_of(db: &Db, fired: &[Fired]) -> Vec<AlertNotice> {
    let mut notices = Vec::new();
    for f in fired {
        let Some(kind) = notice_kind(&f.transition) else {
            continue;
        };
        let app_name = db
            .get_app(&f.app_id)
            .map(|a| a.name)
            .unwrap_or_else(|_| f.app_id.clone());
        notices.push(AlertNotice {
            app_id: f.app_id.clone(),
            app: app_name,
            rule: f.rule.name.clone(),
            severity: f.transition.severity,
            subject: subject_name(db, &f.subject),
            kind,
            at_ms: f.transition.at_ms,
            target: f.target.clone(),
        });
    }
    notices
}

/// Tells the UI and the notifier about `fired`.
fn announce(app: &App, fired: &[Fired], notices: &[AlertNotice], generic: bool, catch_up: bool) {
    let state = &app.monitor.service.alerts;
    if !fired.is_empty() {
        state.started.store(true, Ordering::SeqCst);
    }
    let events = state.events.lock().unwrap().clone();
    if let Some(sink) = events {
        let mut alive = true;
        for f in fired {
            alive = alive
                && sink(AlertEvent {
                    app_id: f.app_id.clone(),
                    entry_id: f.entry_id.clone(),
                    rule_id: f.rule.id.to_string(),
                    rule_name: f.rule.name.clone(),
                    subject: f.subject.clone(),
                    kind: f.transition.kind,
                    severity: f.transition.severity,
                    at_ms: f.transition.at_ms,
                });
        }
        if !alive {
            state.events.lock().unwrap().take();
        }
    }
    let notifier = state.notifier.lock().unwrap().clone();
    if let Some(sink) = notifier {
        for notification in notifications(notices, generic, catch_up) {
            if !sink(notification) {
                state.notifier.lock().unwrap().take();
                break;
            }
        }
    }
}

/// The desktop subject of an agent's subject on `host_id`: the component
/// of a component rule, the host for `host`, else `<host id>/<subject>`.
fn desktop_subject(row: &RuleRow, host_id: &str, agent: &str) -> String {
    match &row.component_id {
        Some(component) => component.clone(),
        None if agent == "host" => host_id.to_string(),
        None => format!("{host_id}/{agent}"),
    }
}

/// Keeps the desktop's own state of a rule an agent evaluates in step with
/// what the agent recorded for the desktop's subject, so the desktop takes
/// the rule back from where the agent left it: an alert the agent resolved
/// is not resolved again, and one it left firing is resolved here when the
/// condition is gone.
fn mirror(db: &Db, rule_id: &str, subject: &str, transition: &Transition) -> CmdResult<()> {
    let saved = db
        .rule_states()
        .map_err(|e| db_err("monitoring", e))?
        .into_iter()
        .find(|s| s.rule_id == rule_id && s.subject == subject)
        .and_then(|s| serde_json::from_str::<RuleState>(&s.state_json).ok());
    let mut state = saved.unwrap_or_else(|| RuleState::new(SubjectId::new(subject)));
    match transition.kind {
        TransitionKind::StartedFiring if !state.is_firing() => {
            state.phase = Phase::Firing(FiringInfo {
                since_ms: transition.at_ms,
                last_notified_ms: transition.notify.then_some(transition.at_ms),
                acknowledged: false,
            });
        }
        TransitionKind::Resolved if state.is_firing() => state.phase = Phase::Ok,
        _ => return Ok(()),
    }
    db.save_rule_state(rule_id, subject, &json(&state)?)
        .map_err(|e| db_err("monitoring", e))
}

/// Folds transitions an agent on `host_id` recorded into the inbox, and
/// tells the UI and the notifier like a round does. A transition of a rule
/// the desktop no longer has is dropped. Blocking.
pub(crate) fn fold_agent(
    app: &App,
    host_id: &str,
    transitions: Vec<Transition>,
    catch_up: bool,
) -> CmdResult<usize> {
    if transitions.is_empty() {
        return Ok(0);
    }
    let state = &app.monitor.service.alerts;
    let _one = state.round.lock().unwrap();
    let (fired, notices, generic) = {
        let db = app.state.db.lock().unwrap();
        let rows: HashMap<String, RuleRow> = db
            .list_rules(None)
            .map_err(|e| db_err("monitoring", e))?
            .into_iter()
            .map(|r| (r.id.clone(), r))
            .collect();
        let mut fired = Vec::new();
        for mut transition in transitions {
            let Some(row) = rows.get(transition.rule.as_str()) else {
                continue;
            };
            let Ok(rule) = parse(row) else { continue };
            let own = row.component_id.is_some() || transition.subject.as_str() == "host";
            let subject = desktop_subject(row, host_id, transition.subject.as_str());
            transition.subject = SubjectId::new(&subject);
            let (entry_id, jump) = fold(&db, row, &rule, &mut transition, None)?;
            if own {
                mirror(&db, &row.id, &subject, &transition)?;
            }
            fired.push(Fired {
                app_id: row.app_id.clone(),
                entry_id,
                rule,
                subject,
                transition,
                target: jump,
            });
        }
        let notices = notices_of(&db, &fired);
        let generic = db.alert_settings().map(|s| s.generic_text).unwrap_or(false);
        (fired, notices, generic)
    };
    let catch_up = catch_up || !state.started.load(Ordering::SeqCst);
    announce(app, &fired, &notices, generic, catch_up);
    Ok(fired.len())
}

/// Evaluates `rounds` in their order (observations a hub recorded, each
/// at the time it happened, then its current values) and tells the UI and
/// the notifier once; a catch-up is summed up. Returns how many
/// transitions there were. Blocking.
pub(crate) fn fold_rounds(app: &App, rounds: Vec<Round>, catch_up: bool) -> CmdResult<usize> {
    let rounds: Vec<Round> = rounds.into_iter().filter(|r| !r.is_empty()).collect();
    if rounds.is_empty() {
        return Ok(0);
    }
    let state = &app.monitor.service.alerts;
    let _one = state.round.lock().unwrap();
    let (fired, notices, generic) = {
        let mut db = app.state.db.lock().unwrap();
        if !state.seeded.swap(true, Ordering::SeqCst) {
            seed_all(&mut db)?;
        }
        let mut fired = Vec::new();
        for round in &rounds {
            fired.extend(evaluate_round(&db, round)?);
        }
        let notices = notices_of(&db, &fired);
        let generic = db.alert_settings().map(|s| s.generic_text).unwrap_or(false);
        (fired, notices, generic)
    };
    let catch_up = catch_up || !state.started.load(Ordering::SeqCst);
    announce(app, &fired, &notices, generic, catch_up);
    Ok(fired.len())
}

/// Runs one round and tells the UI and the notifier. Blocking.
pub(crate) fn process(app: &App, round: Round) {
    if let Err(error) = try_process(app, round) {
        crate::logging::warn(&format!(
            "monitoring: alert round failed: {}",
            error.message
        ));
    }
}

fn try_process(app: &App, round: Round) -> CmdResult<()> {
    let state = &app.monitor.service.alerts;
    let _one = state.round.lock().unwrap();
    let (fired, notices, generic) = {
        let mut db = app.state.db.lock().unwrap();
        if !state.seeded.swap(true, Ordering::SeqCst) {
            seed_all(&mut db)?;
            let _ = db.prune_inbox(round.now_ms - KEEP_CLOSED_MS);
        }
        let fired = evaluate_round(&db, &round)?;
        let notices = notices_of(&db, &fired);
        let generic = db.alert_settings().map(|s| s.generic_text).unwrap_or(false);
        (fired, notices, generic)
    };
    let catch_up = !state.started.load(Ordering::SeqCst) || round.reconnected;
    announce(app, &fired, &notices, generic, catch_up);
    Ok(())
}

/// Feeds one live event to the engine. Blocking.
pub(crate) fn observe_live(app: &App, event: &LiveEvent) {
    let components: Vec<ComponentRecord> = {
        let db = app.state.db.lock().unwrap();
        match db.list_host_components() {
            Ok(list) => list,
            Err(_) => return,
        }
    };
    let kinds: HashMap<String, String> = components
        .iter()
        .map(|c| (c.id.clone(), c.kind.clone()))
        .collect();
    let mut on_host: HashMap<String, Vec<String>> = HashMap::new();
    for c in &components {
        if let Some(host) = &c.host_id {
            on_host.entry(host.clone()).or_default().push(c.id.clone());
        }
    }
    let mut round = Round::new(now_ms());
    round.skip = crate::monitoring::agent::delegated(app);
    from_live(event, &kinds, &on_host, &mut round);
    {
        let mut down = app.monitor.service.alerts.down.lock().unwrap();
        match event {
            LiveEvent::Read { host_id, .. } => round.reconnected = down.remove(host_id),
            LiveEvent::Failed { host_id, .. } => {
                down.insert(host_id.clone());
            }
            LiveEvent::Skipped { .. } => {}
        }
    }
    if !round.is_empty() {
        process(app, round);
    }
}

/// Polls the provider signals that enabled rules need, for the apps in
/// `only` (every app with `None`), and runs the round. Blocking.
pub(crate) fn poll_providers(app: &App, only: Option<&HashSet<String>>) {
    let (components, needed) = {
        let db = app.state.db.lock().unwrap();
        let Ok(rules) = db.list_rules(None) else {
            return;
        };
        let mut needed = HashSet::new();
        let mut wanted = HashSet::new();
        for row in &rules {
            if only.is_some_and(|apps| !apps.contains(&row.app_id)) {
                continue;
            }
            let (Some(component), Ok(rule)) = (&row.component_id, parse(row)) else {
                continue;
            };
            if rule.enabled {
                needed.insert((component.clone(), rule.signal.as_str().to_string()));
                wanted.insert(component.clone());
            }
        }
        let mut components = Vec::new();
        for id in wanted {
            if let Ok(c) = db.get_component(&id) {
                if PROVIDER_KINDS.contains(&c.kind.as_str()) {
                    components.push(c);
                }
            }
        }
        (components, needed)
    };
    if components.is_empty() {
        return;
    }
    let mut round = Round::new(now_ms());
    with_ctx(app, |ctx| {
        from_providers(ctx, &components, &needed, &mut round)
    });
    if !round.is_empty() {
        process(app, round);
    }
}

/// The observer the scheduler calls for every host outcome: the engine's
/// work goes to the blocking pool, so the scheduler never waits for it. A
/// host read also lets its agent, if any, catch up (rate limited).
pub(crate) fn observer(app: &Arc<App>) -> Sink<LiveEvent> {
    let weak = Arc::downgrade(app);
    Arc::new(move |event: LiveEvent| {
        if let Some(app) = weak.upgrade() {
            if let LiveEvent::Read { host_id, .. } = &event {
                crate::monitoring::agent::sync_soon(&app, host_id);
            }
            let rt = app.rt.clone();
            rt.spawn_blocking(move || observe_live(&app, &event));
        }
        true
    })
}
