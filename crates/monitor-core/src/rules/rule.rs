//! What a rule is: its signal, condition, hold, severity, scope and the
//! settings that decide when it notifies.

use super::{AppId, KindKey, RuleId, SignalName, SubjectId, UnixMs};
use serde::{Deserialize, Serialize};

/// How loud an alert is. Ordered from quiet to loud, so the inbox can keep
/// the loudest of a group.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    Info,
    Warning,
    Critical,
}

/// One observed value of a signal.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Value {
    /// A measurement or a count.
    Number(f64),
    /// A state word (`running`, `failed`) or a fingerprint that changes when
    /// what it summarises changes (the set of listening ports).
    Text(String),
}

/// When a rule's signal counts as bad.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Condition {
    /// The number is greater than `value`.
    Above { value: f64 },
    /// The number is less than `value`.
    Below { value: f64 },
    /// The number equals `value` exactly; meant for counts and codes.
    Equal { value: f64 },
    /// The number differs from `value`.
    NotEqual { value: f64 },
    /// The number is below `low` or above `high`.
    Outside { low: f64, high: f64 },
    /// The state word is one of `any_of` (compared without case).
    StateIs { any_of: Vec<String> },
    /// The value differs from the previous one. The first value seen is the
    /// baseline and never fires. An event has no end worth telling, so the
    /// unchanged value that follows resolves it without a notification.
    Changed,
    /// Nothing was observed for `secs` seconds (a job that stopped
    /// reporting). The silence is the condition, so such a rule never
    /// enters No data.
    NoDataFor { secs: u64 },
}

impl Condition {
    /// Whether `value` is bad, or `None` when the value cannot be judged by
    /// this condition (a word for a numeric condition, NaN). `previous` is
    /// the last value seen, for [`Condition::Changed`].
    pub(super) fn check(&self, value: &Value, previous: Option<&Value>) -> Option<bool> {
        if let Value::Number(number) = value {
            if number.is_nan() {
                return None;
            }
        }
        match (self, value) {
            (Self::Above { value: limit }, Value::Number(n)) => Some(*n > *limit),
            (Self::Below { value: limit }, Value::Number(n)) => Some(*n < *limit),
            (Self::Equal { value: limit }, Value::Number(n)) => Some(*n == *limit),
            (Self::NotEqual { value: limit }, Value::Number(n)) => Some(*n != *limit),
            (Self::Outside { low, high }, Value::Number(n)) => Some(*n < *low || *n > *high),
            (Self::StateIs { any_of }, Value::Text(word)) => {
                Some(any_of.iter().any(|bad| bad.eq_ignore_ascii_case(word)))
            }
            (Self::Changed, _) => Some(previous.is_some_and(|before| before != value)),
            // An observation is the opposite of silence.
            (Self::NoDataFor { .. }, _) => Some(false),
            _ => None,
        }
    }

    /// Whether the rule describes an event rather than a lasting condition.
    pub fn is_event(&self) -> bool {
        matches!(self, Self::Changed)
    }
}

/// What a rule covers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "scope", rename_all = "snake_case")]
pub enum Scope {
    /// Every component of one app.
    App { app: AppId },
    /// One component (or one host).
    Component { component: SubjectId },
    /// Every component of a kind, in one app or, without `app`, in all.
    Kind { kind: KindKey, app: Option<AppId> },
}

/// Where a rule came from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "origin", rename_all = "snake_case")]
pub enum Origin {
    /// Added with its component from [`super::DEFAULT_RULES`]; `key` names
    /// the row, so the UI can offer to restore the default.
    Default { key: String },
    /// Written by the user.
    User,
}

/// An alert rule (ADR-048). Rules are written in the desktop and pushed to
/// agents; `version` rises with every change of its definition.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Rule {
    pub id: RuleId,
    pub name: String,
    /// One sentence for the user: what the alert means and what to check.
    pub description: String,
    pub signal: SignalName,
    pub condition: Condition,
    /// How long the condition must hold before the rule fires; 0 fires on
    /// the first bad observation.
    pub hold_secs: u64,
    pub severity: Severity,
    pub scope: Scope,
    /// Reminder interval while firing; 0 never reminds.
    pub repeat_secs: u64,
    /// Silence after which the rule enters No data; `None` never does.
    pub no_data_secs: Option<u64>,
    pub enabled: bool,
    /// Rises with every edit of the definition. A mute is not an edit.
    pub version: u32,
    pub origin: Origin,
    /// A timed mute of every subject of the rule. It is user state, not
    /// definition, so setting it does not raise `version`.
    pub muted_until_ms: Option<UnixMs>,
}

impl Rule {
    /// Whether this rule covers `component` of kind `kind` in `app`.
    pub fn applies_to(&self, app: &AppId, component: &SubjectId, kind: &KindKey) -> bool {
        match &self.scope {
            Scope::App { app: wanted } => wanted == app,
            Scope::Component { component: wanted } => wanted == component,
            Scope::Kind {
                kind: wanted,
                app: wanted_app,
            } => wanted == kind && wanted_app.as_ref().is_none_or(|only| only == app),
        }
    }

    /// Whether the rule-wide mute is in force at `now`.
    pub fn is_muted(&self, now: UnixMs) -> bool {
        self.muted_until_ms.is_some_and(|until| now < until)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn number(n: f64) -> Value {
        Value::Number(n)
    }

    #[test]
    fn numeric_conditions_compare_as_their_names_say() {
        assert_eq!(
            Condition::Above { value: 90.0 }.check(&number(90.5), None),
            Some(true)
        );
        assert_eq!(
            Condition::Above { value: 90.0 }.check(&number(90.0), None),
            Some(false)
        );
        assert_eq!(
            Condition::Below { value: 14.0 }.check(&number(3.0), None),
            Some(true)
        );
        assert_eq!(
            Condition::Equal { value: 1.0 }.check(&number(1.0), None),
            Some(true)
        );
        assert_eq!(
            Condition::NotEqual { value: 0.0 }.check(&number(0.0), None),
            Some(false)
        );
        let band = Condition::Outside {
            low: 10.0,
            high: 20.0,
        };
        assert_eq!(band.check(&number(25.0), None), Some(true));
        assert_eq!(band.check(&number(15.0), None), Some(false));
    }

    #[test]
    fn a_value_of_the_wrong_type_or_nan_cannot_be_judged() {
        let above = Condition::Above { value: 1.0 };
        assert_eq!(above.check(&Value::Text("x".into()), None), None);
        assert_eq!(above.check(&number(f64::NAN), None), None);
        let state = Condition::StateIs {
            any_of: vec!["failed".into()],
        };
        assert_eq!(state.check(&number(1.0), None), None);
    }

    #[test]
    fn state_words_match_without_case() {
        let state = Condition::StateIs {
            any_of: vec!["failed".into(), "inactive".into()],
        };
        assert_eq!(state.check(&Value::Text("FAILED".into()), None), Some(true));
        assert_eq!(
            state.check(&Value::Text("running".into()), None),
            Some(false)
        );
    }

    #[test]
    fn changed_needs_a_baseline_and_a_different_value() {
        let first = Value::Text("22,80".into());
        let second = Value::Text("22,80,8080".into());
        assert_eq!(Condition::Changed.check(&first, None), Some(false));
        assert_eq!(Condition::Changed.check(&first, Some(&first)), Some(false));
        assert_eq!(Condition::Changed.check(&second, Some(&first)), Some(true));
    }

    #[test]
    fn a_kind_scope_limited_to_an_app_covers_only_that_app() {
        let rule = Rule {
            id: RuleId::new("r"),
            name: String::new(),
            description: String::new(),
            signal: SignalName::new("s"),
            condition: Condition::Changed,
            hold_secs: 0,
            severity: Severity::Info,
            scope: Scope::Kind {
                kind: KindKey::new("service.systemd"),
                app: Some(AppId::new("shop").unwrap()),
            },
            repeat_secs: 0,
            no_data_secs: None,
            enabled: true,
            version: 1,
            origin: Origin::User,
            muted_until_ms: None,
        };
        let web = SubjectId::new("web");
        let service = KindKey::new("service.systemd");
        assert!(rule.applies_to(&AppId::new("shop").unwrap(), &web, &service));
        assert!(!rule.applies_to(&AppId::new("blog").unwrap(), &web, &service));
        assert!(!rule.applies_to(
            &AppId::new("shop").unwrap(),
            &web,
            &KindKey::new(crate::rules::kinds::HOST)
        ));
    }
}
