//! Transitions a host's agent recorded (`events.since`): folded into the
//! inbox like the desktop's own, with the desktop's own state of the rule
//! kept in step, so a rule changes hands between the two without a second
//! alert; the notifier hears one sync at once.

use std::collections::HashMap;
use std::sync::atomic::Ordering;

use senvakara_monitor_core::rules::{
    FiringInfo, Phase, RuleState, SubjectId, Transition, TransitionKind,
};
use senvakara_storage::{Db, RuleRow};

use super::{fold, json, notices_of, show, tell, AlertNotice, Fired};
use crate::monitoring::alerts::rules::parse;
use crate::state::{db_err, CmdResult};
use crate::App;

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

/// More alerts than this from one sync of an agent are summed up in one
/// notification, so an agent cannot flood the desktop.
const MAX_TOLD_ONE_BY_ONE: usize = 5;

/// What the pages of one agent sync have for the notifier: told once, by
/// [`tell_agent`], when the sync has read them all.
#[derive(Debug, Default)]
pub(crate) struct Heard {
    notices: Vec<AlertNotice>,
    generic: bool,
    /// Nothing had fired in this session before: the batch is summed up.
    first: bool,
}

impl Heard {
    pub(crate) fn merge(&mut self, other: Heard) {
        self.notices.extend(other.notices);
        self.generic = other.generic;
        self.first |= other.first;
    }
}

/// Tells the notifier what one agent sync heard; `catch_up`, a batch of
/// [`MAX_TOLD_ONE_BY_ONE`] or more is summed up.
pub(crate) fn tell_agent(app: &App, heard: &Heard, catch_up: bool) {
    let sum = catch_up || heard.first || heard.notices.len() > MAX_TOLD_ONE_BY_ONE;
    tell(app, &heard.notices, heard.generic, sum);
}

/// Folds transitions an agent on `host_id` recorded into the inbox and
/// tells the UI like a round does; the notifier hears them through
/// [`tell_agent`]. A transition of a rule the desktop no longer has is
/// dropped. Blocking.
pub(crate) fn fold_agent(
    app: &App,
    host_id: &str,
    transitions: Vec<Transition>,
) -> CmdResult<(usize, Heard)> {
    if transitions.is_empty() {
        return Ok((0, Heard::default()));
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
    let heard = Heard {
        notices,
        generic,
        first: !state.started.load(Ordering::SeqCst),
    };
    show(app, &fired);
    Ok((fired.len(), heard))
}
