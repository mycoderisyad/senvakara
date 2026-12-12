//! Rules of an app: the defaults a component gets, and edit, mute, remove
//! and reset from the Alerts tab. Every rule covers one subject (a
//! component, or a host inside one app), so a rule's scope is always
//! `Scope::Component`.

use std::sync::Arc;

use senvakara_core::{CoreError, ErrorCode};
use senvakara_monitor_core::rules::{
    default_rules, kinds, Condition, DefaultRule, KindKey, Rule, RuleId, RuleState, Scope,
    Severity, SubjectId, DEFAULT_RULES,
};
use senvakara_storage::{ComponentRecord, Db, RuleRow, RuleSave};
use serde::{Deserialize, Serialize};

use crate::state::{db_err, CmdResult};
use crate::App;

const MAX_NAME: usize = 120;
const MAX_DESCRIPTION: usize = 1000;
const DAY: u64 = 86_400;

/// A rule as the Alerts tab shows it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct RuleView {
    pub rule: Rule,
    pub app_id: String,
    /// The component the rule covers, or `None` for a host rule.
    pub component_id: Option<String>,
    /// The host a host rule covers.
    pub host_id: Option<String>,
    /// The row of the default table, when it came from there.
    pub default_key: Option<String>,
    pub updated_at: String,
}

/// A default rule the user removed; it can be put back.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RemovedDefault {
    pub rule_id: String,
    pub subject: String,
    pub default_key: String,
    pub name: String,
}

/// What an edit changes; `None` keeps the field. The signal and the
/// subject of a rule cannot be changed.
#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
pub struct RuleEdit {
    pub name: Option<String>,
    pub description: Option<String>,
    pub condition: Option<Condition>,
    pub hold_secs: Option<u64>,
    pub severity: Option<Severity>,
    pub repeat_secs: Option<u64>,
    /// `Some(None)` turns No data off.
    pub no_data_secs: Option<Option<u64>>,
    pub enabled: Option<bool>,
}

fn invalid(message: impl Into<String>) -> CoreError {
    CoreError::new(ErrorCode::InvalidInput, message)
}

fn corrupt(error: serde_json::Error) -> CoreError {
    CoreError::new(
        ErrorCode::InternalError,
        format!("a stored rule could not be read: {error}"),
    )
}

/// The row of the default table named `key`.
fn row(key: &str) -> Option<&'static DefaultRule> {
    DEFAULT_RULES.iter().find(|row| row.key == key)
}

fn is_host_row(row: &DefaultRule) -> bool {
    row.kinds.contains(&kinds::HOST)
}

/// The default `row` for a component, or for a host inside an app. A host
/// rule's id names the app too: each app judges its hosts on its own.
fn default_rule(row: &DefaultRule, app_id: &str, subject: &str) -> Rule {
    let mut rule = row.rule(Scope::Component {
        component: SubjectId::new(subject),
    });
    if is_host_row(row) {
        rule.id = RuleId::new(format!("default.{}.host:{subject}.app:{app_id}", row.key));
    }
    rule
}

fn save_of(rule: &Rule, app_id: &str, subject: &str, host: bool) -> CmdResult<RuleSave> {
    let key = match &rule.origin {
        senvakara_monitor_core::rules::Origin::Default { key } => Some(key.clone()),
        senvakara_monitor_core::rules::Origin::User => None,
    };
    Ok(RuleSave {
        id: rule.id.as_str().to_string(),
        app_id: app_id.into(),
        component_id: (!host).then(|| subject.to_string()),
        host_id: host.then(|| subject.to_string()),
        default_key: key,
        version: rule.version,
        muted_until_ms: rule.muted_until_ms,
        rule_json: serde_json::to_string(rule).map_err(corrupt)?,
    })
}

/// Gives `component` the defaults of its kind and, on a host, the host
/// rules of its host in its app; each only once. Returns how many rules
/// were added.
pub(crate) fn seed_component(db: &mut Db, component: &ComponentRecord) -> CmdResult<usize> {
    let app = &component.app_id;
    let scope = Scope::Component {
        component: SubjectId::new(&component.id),
    };
    let own: Vec<RuleSave> = default_rules(&KindKey::new(&component.kind), &scope)
        .iter()
        .map(|rule| save_of(rule, app, &component.id, false))
        .collect::<CmdResult<_>>()?;
    let mut added = db
        .seed_rules(&component.id, &own)
        .map_err(|e| db_err("monitoring", e))?
        .len();
    if let Some(host) = &component.host_id {
        let host_rules: Vec<RuleSave> = DEFAULT_RULES
            .iter()
            .filter(|row| is_host_row(row))
            .map(|row| save_of(&default_rule(row, app, host), app, host, true))
            .collect::<CmdResult<_>>()?;
        added += db
            .seed_rules(host, &host_rules)
            .map_err(|e| db_err("monitoring", e))?
            .len();
    }
    Ok(added)
}

/// Gives every component of every app the defaults it never had: the
/// one-time backfill of components added before rules existed. Cheap and
/// idempotent, so it runs whenever the rules are first needed.
pub(crate) fn seed_all(db: &mut Db) -> CmdResult<usize> {
    let mut added = 0;
    for app in db.list_apps().map_err(|e| db_err("monitoring", e))? {
        for component in db
            .list_components(&app.id)
            .map_err(|e| db_err("monitoring", e))?
        {
            added += seed_component(db, &component)?;
        }
    }
    Ok(added)
}

/// Seeds the components just added; a failure is logged, never shown:
/// the component is added either way and the backfill tries again.
pub(crate) fn seed_quietly(db: &mut Db, components: &[ComponentRecord]) {
    for component in components {
        if let Err(error) = seed_component(db, component) {
            crate::logging::warn(&format!(
                "monitoring: default rules not added: {}",
                error.message
            ));
        }
    }
}

pub(crate) fn parse(row: &RuleRow) -> CmdResult<Rule> {
    serde_json::from_str(&row.rule_json).map_err(corrupt)
}

fn view(row: RuleRow) -> CmdResult<RuleView> {
    Ok(RuleView {
        rule: parse(&row)?,
        app_id: row.app_id,
        component_id: row.component_id,
        host_id: row.host_id,
        default_key: row.default_key,
        updated_at: row.updated_at,
    })
}

pub(crate) fn list(db: &mut Db, app_id: &str) -> CmdResult<Vec<RuleView>> {
    db.get_app(app_id).map_err(|e| db_err("monitoring", e))?;
    seed_all(db)?;
    db.list_rules(Some(app_id))
        .map_err(|e| db_err("monitoring", e))?
        .into_iter()
        .map(view)
        .collect()
}

fn store(db: &Db, row: &RuleRow, rule: &Rule) -> CmdResult<RuleView> {
    let subject = row.component_id.as_deref().or(row.host_id.as_deref());
    let save = save_of(
        rule,
        &row.app_id,
        subject.unwrap_or_default(),
        row.host_id.is_some(),
    )?;
    view(db.update_rule(&save).map_err(|e| db_err("monitoring", e))?)
}

fn finite(n: f64) -> CmdResult<()> {
    if n.is_finite() {
        Ok(())
    } else {
        Err(invalid("A threshold must be a number."))
    }
}

fn check_condition(condition: &Condition) -> CmdResult<()> {
    match condition {
        Condition::Above { value }
        | Condition::Below { value }
        | Condition::Equal { value }
        | Condition::NotEqual { value } => finite(*value),
        Condition::Outside { low, high } => {
            finite(*low)?;
            finite(*high)?;
            if low < high {
                Ok(())
            } else {
                Err(invalid("The low end must be below the high end."))
            }
        }
        Condition::StateIs { any_of } if any_of.iter().all(|w| w.trim().is_empty()) => {
            Err(invalid("Name at least one state."))
        }
        Condition::NoDataFor { secs } if *secs == 0 || *secs > 30 * DAY => {
            Err(invalid("Silence must be 1 second to 30 days."))
        }
        _ => Ok(()),
    }
}

/// Applies `edit` and raises the version when the definition changed.
pub(crate) fn edit(db: &Db, id: &str, edit: RuleEdit) -> CmdResult<RuleView> {
    let row = db.get_rule(id).map_err(|e| db_err("monitoring", e))?;
    let before = parse(&row)?;
    let mut rule = before.clone();
    if let Some(name) = edit.name {
        let name = name.trim();
        if name.is_empty() || name.chars().count() > MAX_NAME {
            return Err(invalid(format!(
                "A rule name needs 1 to {MAX_NAME} characters."
            )));
        }
        rule.name = name.into();
    }
    if let Some(description) = edit.description {
        if description.chars().count() > MAX_DESCRIPTION {
            return Err(invalid("The description is too long."));
        }
        rule.description = description.trim().into();
    }
    if let Some(condition) = edit.condition {
        check_condition(&condition)?;
        rule.condition = condition;
    }
    let limited = |secs: u64, max: u64, what: &str| {
        if secs > max {
            Err(invalid(format!("{what} is too long.")))
        } else {
            Ok(secs)
        }
    };
    if let Some(hold) = edit.hold_secs {
        rule.hold_secs = limited(hold, 7 * DAY, "The hold")?;
    }
    if let Some(repeat) = edit.repeat_secs {
        rule.repeat_secs = limited(repeat, 30 * DAY, "The reminder interval")?;
    }
    if let Some(no_data) = edit.no_data_secs {
        rule.no_data_secs = match no_data {
            Some(secs) => Some(limited(secs.max(1), 30 * DAY, "The no-data time")?),
            None => None,
        };
    }
    if let Some(severity) = edit.severity {
        rule.severity = severity;
    }
    if let Some(enabled) = edit.enabled {
        rule.enabled = enabled;
    }
    if rule == before {
        return view(row);
    }
    rule.version = before.version.saturating_add(1);
    store(db, &row, &rule)
}

/// Mutes the whole rule until `until_ms`, or unmutes it with `None`. A
/// mute is not an edit: the version stays.
pub(crate) fn mute(db: &Db, id: &str, until_ms: Option<i64>) -> CmdResult<RuleView> {
    let row = db.get_rule(id).map_err(|e| db_err("monitoring", e))?;
    let mut rule = parse(&row)?;
    rule.muted_until_ms = until_ms;
    store(db, &row, &rule)
}

/// Mutes one subject of a rule until `until_ms`, or unmutes it.
pub(crate) fn mute_subject(
    db: &Db,
    id: &str,
    subject: &str,
    until_ms: Option<i64>,
) -> CmdResult<()> {
    let row = db.get_rule(id).map_err(|e| db_err("monitoring", e))?;
    let rule = parse(&row)?;
    if let Scope::Component { component } = &rule.scope {
        if component.as_str() != subject {
            return Err(invalid("This rule does not cover that subject."));
        }
    }
    let stored = db
        .rule_states()
        .map_err(|e| db_err("monitoring", e))?
        .into_iter()
        .find(|s| s.rule_id == id && s.subject == subject);
    let mut state = match stored {
        Some(s) => serde_json::from_str(&s.state_json).map_err(corrupt)?,
        None => RuleState::new(SubjectId::new(subject)),
    };
    match until_ms {
        Some(until) => state.mute_until(until),
        None => state.unmute(),
    }
    let json = serde_json::to_string(&state).map_err(corrupt)?;
    db.save_rule_state(id, subject, &json)
        .map_err(|e| db_err("monitoring", e))
}

/// Removes a rule. A removed default is remembered and not given again.
pub(crate) fn remove(db: &mut Db, id: &str) -> CmdResult<()> {
    db.delete_rule(id).map_err(|e| db_err("monitoring", e))
}

/// The defaults removed from the subjects of `app_id`.
pub(crate) fn removed(db: &Db, app_id: &str) -> CmdResult<Vec<RemovedDefault>> {
    Ok(db
        .rule_seeds(app_id)
        .map_err(|e| db_err("monitoring", e))?
        .into_iter()
        .filter(|seed| seed.removed)
        .map(|seed| RemovedDefault {
            name: row(&seed.default_key)
                .map(|row| row.name.to_string())
                .unwrap_or_else(|| seed.default_key.clone()),
            rule_id: seed.rule_id,
            subject: seed.subject,
            default_key: seed.default_key,
        })
        .collect())
}

/// Puts a default rule of `app_id` back as the table defines it: resets an
/// edited one or restores a removed one. Its state starts over.
pub(crate) fn reset(db: &mut Db, app_id: &str, id: &str) -> CmdResult<RuleView> {
    let seed = db
        .rule_seeds(app_id)
        .map_err(|e| db_err("monitoring", e))?
        .into_iter()
        .find(|seed| seed.rule_id == id)
        .ok_or_else(|| invalid("Only a default rule of this app can be reset."))?;
    let table = row(&seed.default_key)
        .ok_or_else(|| invalid("This default rule is no longer in the table."))?;
    let mut rule = default_rule(table, app_id, &seed.subject);
    if let Ok(current) = db.get_rule(id) {
        rule.version = parse(&current)?.version.saturating_add(1);
    }
    let save = save_of(&rule, app_id, &seed.subject, is_host_row(table))?;
    view(
        db.restore_rule(&save)
            .map_err(|e| db_err("monitoring", e))?,
    )
}

impl App {
    /// The rules of `app_id`; components added before rules existed get
    /// their defaults first.
    pub fn monitoring_rules(&self, app_id: String) -> CmdResult<Vec<RuleView>> {
        list(&mut self.state.db.lock().unwrap(), &app_id)
    }

    /// The default rules removed from `app_id`, to offer putting them back.
    pub fn monitoring_removed_defaults(&self, app_id: String) -> CmdResult<Vec<RemovedDefault>> {
        removed(&self.state.db.lock().unwrap(), &app_id)
    }

    /// Edits a rule; the version rises when the definition changed.
    pub fn monitoring_edit_rule(&self, rule_id: String, change: RuleEdit) -> CmdResult<RuleView> {
        edit(&self.state.db.lock().unwrap(), &rule_id, change)
    }

    /// Mutes the whole rule until `until_ms` (ms since 1970), or unmutes
    /// it with `None`.
    pub fn monitoring_mute_rule(
        &self,
        rule_id: String,
        until_ms: Option<i64>,
    ) -> CmdResult<RuleView> {
        mute(&self.state.db.lock().unwrap(), &rule_id, until_ms)
    }

    /// Mutes one subject (component or host id) of a rule, or unmutes it.
    /// When a host's agent evaluates the rule, its subjects there are
    /// muted too (in the background). A whole-rule mute reaches the agent
    /// with the next push of the rules.
    pub fn monitoring_mute_subject(
        self: &Arc<Self>,
        rule_id: String,
        subject: String,
        until_ms: Option<i64>,
    ) -> CmdResult<()> {
        mute_subject(&self.state.db.lock().unwrap(), &rule_id, &subject, until_ms)?;
        crate::monitoring::agent::forward(
            self,
            &rule_id,
            crate::monitoring::agent::Forward::Mute { until_ms },
        );
        Ok(())
    }

    /// Removes a rule; a removed default does not come back by itself.
    pub fn monitoring_remove_rule(&self, rule_id: String) -> CmdResult<()> {
        remove(&mut self.state.db.lock().unwrap(), &rule_id)
    }

    /// Resets an edited default rule, or restores a removed one.
    pub fn monitoring_reset_rule(
        self: &Arc<Self>,
        app_id: String,
        rule_id: String,
    ) -> CmdResult<RuleView> {
        reset(&mut self.state.db.lock().unwrap(), &app_id, &rule_id)
    }
}
