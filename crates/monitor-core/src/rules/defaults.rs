//! Default rules per component kind (MON-IMPL-29, MONITORING.md §6).
//! Adding a component adds the rules of its kind, so the first install is
//! useful without configuration; each can be edited, muted or removed.
//!
//! Every threshold, hold and repeat below is a **starting value**, chosen
//! from what the signal means, not measured on real hosts. They are to be
//! tuned once the agent runs on the test hosts.

use super::rule::{Condition, Origin, Rule, Scope, Severity};
use super::{kinds, KindKey, RuleId, SignalName};

const MINUTE: u64 = 60;
const HOUR: u64 = 60 * MINUTE;
const DAY: u64 = 24 * HOUR;

/// The condition of a default rule, in a form a static table can hold.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum DefaultCondition {
    Above(f64),
    Below(f64),
    StateIs(&'static [&'static str]),
    Changed,
}

/// One row of [`DEFAULT_RULES`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DefaultRule {
    /// Stable name of the row, kept in [`Origin::Default`].
    pub key: &'static str,
    /// The kinds it belongs to: stored names of component kinds, or
    /// [`kinds::HOST`] (see [`kinds`]).
    pub kinds: &'static [&'static str],
    pub name: &'static str,
    pub description: &'static str,
    pub signal: &'static str,
    pub condition: DefaultCondition,
    pub hold_secs: u64,
    pub severity: Severity,
    pub repeat_secs: u64,
    pub no_data_secs: Option<u64>,
}

impl DefaultRule {
    /// The rule this row gives, covering `scope`, at version 1. Its id
    /// names the row and the scope, so one row gives one rule per scope.
    pub fn rule(&self, scope: Scope) -> Rule {
        let target = match &scope {
            Scope::App { app } => format!("app:{app}"),
            Scope::Component { component } => format!("component:{component}"),
            Scope::Kind {
                kind,
                app: Some(app),
            } => format!("kind:{kind}:{app}"),
            Scope::Kind { kind, app: None } => format!("kind:{kind}"),
        };
        Rule {
            id: RuleId::new(format!("default.{}.{target}", self.key)),
            name: self.name.to_owned(),
            description: self.description.to_owned(),
            signal: SignalName::new(self.signal),
            condition: match self.condition {
                DefaultCondition::Above(value) => Condition::Above { value },
                DefaultCondition::Below(value) => Condition::Below { value },
                DefaultCondition::StateIs(words) => Condition::StateIs {
                    any_of: words.iter().map(|word| (*word).to_owned()).collect(),
                },
                DefaultCondition::Changed => Condition::Changed,
            },
            hold_secs: self.hold_secs,
            severity: self.severity,
            scope,
            repeat_secs: self.repeat_secs,
            no_data_secs: self.no_data_secs,
            enabled: true,
            version: 1,
            origin: Origin::Default {
                key: self.key.to_owned(),
            },
            muted_until_ms: None,
        }
    }
}

/// The default rules of a component of `kind`, each covering `scope`
/// (normally the new component itself). An unknown kind has none.
pub fn default_rules(kind: &KindKey, scope: &Scope) -> Vec<Rule> {
    DEFAULT_RULES
        .iter()
        .filter(|row| row.kinds.contains(&kind.as_str()))
        .map(|row| row.rule(scope.clone()))
        .collect()
}

/// The table of default rules. Starting values; see the module docs.
pub const DEFAULT_RULES: &[DefaultRule] = &[
    DefaultRule {
        key: "disk_nearly_full",
        kinds: &[kinds::HOST],
        name: "Disk nearly full",
        description: "A disk of this host is more than 90 % full. Check large \
            logs, old Docker images and backups, and free space before writes \
            start to fail.",
        // Used share of a filesystem; no model signal yet (the model has
        // `disk.used` and `disk.total`).
        signal: "disk.used_percent",
        // 10 % of a 25 GB VPS disk is 2.5 GB: room for a day of noisy logs
        // or a few image pulls, so there is still time to act.
        condition: DefaultCondition::Above(90.0),
        // A backup or a Docker build fills the disk for minutes and frees it.
        hold_secs: 10 * MINUTE,
        severity: Severity::Warning,
        // Disks fill slowly; once a day is reminder enough.
        repeat_secs: DAY,
        // 60 missed samples of 15 s: the source is gone, not the value.
        no_data_secs: Some(15 * MINUTE),
    },
    DefaultRule {
        key: "memory_pressure",
        kinds: &[kinds::HOST],
        name: "Memory pressure",
        description: "Processes on this host keep waiting for memory. Check \
            which service uses the most memory and whether swap is filling, \
            then give the host more memory or limit the service.",
        // Kernel pressure stall information, memory "some", in percent:
        // the model's `Signal::MemoryPressure` of the host.
        signal: "pressure.memory",
        // A fifth of the time stalled on memory is felt by users; a busy
        // small VPS stays under 10.
        condition: DefaultCondition::Above(20.0),
        // A build or a start-up burst ends sooner than five minutes.
        hold_secs: 5 * MINUTE,
        severity: Severity::Warning,
        repeat_secs: 4 * HOUR,
        no_data_secs: Some(15 * MINUTE),
    },
    DefaultRule {
        key: "ssh_login_burst",
        kinds: &[kinds::HOST],
        name: "Burst of failed SSH sign-ins",
        description: "Many SSH sign-ins to this host failed in the last five \
            minutes. Check the Security tab for the source addresses and make \
            sure password sign-in is off or fail2ban is running.",
        signal: "security.ssh_failed_logins_5m",
        // Background scanning of a public sshd is a few tries a minute;
        // twelve a minute for five minutes is a focused attempt.
        condition: DefaultCondition::Above(60.0),
        // The signal already counts over five minutes.
        hold_secs: 0,
        severity: Severity::Warning,
        repeat_secs: HOUR,
        no_data_secs: Some(15 * MINUTE),
    },
    DefaultRule {
        key: "new_listening_port",
        kinds: &[kinds::HOST],
        name: "New listening port",
        description: "The ports this host listens on changed. Check in the \
            Security tab which program opened the port and whether it should \
            be reachable.",
        // A fingerprint of the set of listening ports.
        signal: "security.listening_ports",
        condition: DefaultCondition::Changed,
        hold_secs: 0,
        severity: Severity::Warning,
        // An event: told once.
        repeat_secs: 0,
        no_data_secs: None,
    },
    DefaultRule {
        key: "account_or_key_change",
        kinds: &[kinds::HOST],
        name: "Account or key change",
        description: "A user account or an authorised SSH key on this host was \
            added, removed or changed. Check the Security tab and confirm the \
            change was yours.",
        // A fingerprint of the accounts and authorised keys (by hash).
        signal: "security.accounts_and_keys",
        condition: DefaultCondition::Changed,
        hold_secs: 0,
        // Unexplained access changes are how an intrusion persists.
        severity: Severity::Critical,
        repeat_secs: 0,
        no_data_secs: None,
    },
    DefaultRule {
        key: "service_down",
        kinds: kinds::SERVICES,
        name: "Service down",
        description: "This service is not running. Check its last log lines in \
            the Logs tab, then start it again or fix what stopped it.",
        signal: "service.state",
        // systemd's failed and inactive, Docker's exited and dead.
        condition: DefaultCondition::StateIs(&["failed", "inactive", "exited", "dead"]),
        // A restart policy brings most services back within seconds; the
        // alert should mean it stayed down.
        hold_secs: MINUTE,
        severity: Severity::Critical,
        repeat_secs: HOUR,
        // The state is sampled every 15 s; five quiet minutes mean the
        // source is gone, which No data says on its own.
        no_data_secs: Some(5 * MINUTE),
    },
    DefaultRule {
        key: "restart_loop",
        // A bare process has no restart counter to read.
        kinds: &[kinds::CONTAINER, kinds::COMPOSE, kinds::SYSTEMD],
        name: "Container restart loop",
        description: "This service restarted more than three times in 15 \
            minutes, so it is probably crashing on start. Check its logs \
            around the restarts for the error that ends it.",
        signal: "service.restarts_15m",
        // A deploy or a reload restarts once or twice; more is a loop.
        condition: DefaultCondition::Above(3.0),
        // The signal already counts over 15 minutes.
        hold_secs: 0,
        severity: Severity::Critical,
        repeat_secs: HOUR,
        no_data_secs: Some(5 * MINUTE),
    },
    DefaultRule {
        key: "endpoint_down",
        kinds: &[kinds::WEB_ENDPOINT],
        name: "Endpoint down",
        description: "This address does not answer as expected. Check the \
            incident on the Overview tab for the error, then the service \
            behind the address.",
        // Up or down as decided by the uptime status window.
        signal: "uptime.status",
        condition: DefaultCondition::StateIs(&["down"]),
        // The status window already asks for several failed checks.
        hold_secs: 0,
        severity: Severity::Critical,
        repeat_secs: HOUR,
        // Checks run every minute; 15 quiet minutes mean the hub is away.
        no_data_secs: Some(15 * MINUTE),
    },
    DefaultRule {
        key: "certificate_expiring",
        kinds: &[kinds::WEB_ENDPOINT],
        name: "Certificate expiring",
        description: "The TLS certificate of this address expires in less \
            than 14 days. Check that automatic renewal (certbot, Caddy or the \
            provider) is running and can reach the address.",
        signal: "tls.days_left",
        // ACME clients renew at about 30 days left, so 14 means renewal
        // has failed for two weeks and there is still time to fix it.
        condition: DefaultCondition::Below(14.0),
        hold_secs: 0,
        severity: Severity::Warning,
        repeat_secs: DAY,
        // Expiry is read about once an hour; two days of silence is a gap.
        no_data_secs: Some(2 * DAY),
    },
    DefaultRule {
        key: "server_errors",
        kinds: &[kinds::WEB_SERVER_SITE],
        name: "Server errors",
        description: "More than 5 % of the requests to this site ended in a \
            server error. Check the Access tab for the failing paths and the \
            logs of the service behind them.",
        signal: "access.server_error_percent",
        // A healthy site answers almost every request without a 5xx; one
        // in twenty failing is visible to users.
        condition: DefaultCondition::Above(5.0),
        // A deploy can fail a few requests for a moment.
        hold_secs: 5 * MINUTE,
        severity: Severity::Warning,
        repeat_secs: HOUR,
        no_data_secs: Some(15 * MINUTE),
    },
    DefaultRule {
        key: "failed_deploy",
        kinds: &[kinds::PROVIDER_DEPLOYMENT],
        name: "Failed deploy",
        description: "The latest deployment of this project failed. Check its \
            build log in the Deploys tab and deploy again once it is fixed.",
        // The provider's state of the latest deployment, in lower case.
        signal: "deploy.state",
        condition: DefaultCondition::StateIs(&["error", "failed"]),
        hold_secs: 0,
        severity: Severity::Critical,
        // It stays failed until the next deploy; once is enough.
        repeat_secs: 0,
        no_data_secs: None,
    },
    DefaultRule {
        key: "database_unhealthy",
        kinds: &[kinds::MANAGED_DATABASE],
        name: "Database unhealthy",
        description: "A service of this database reports itself unhealthy. \
            Check the provider's status page and the database logs in the \
            Logs tab.",
        signal: "database.health",
        condition: DefaultCondition::StateIs(&["unhealthy"]),
        // Provider health flickers during short maintenance and restarts.
        hold_secs: 2 * MINUTE,
        severity: Severity::Critical,
        repeat_secs: HOUR,
        // Provider polling is slow; half an hour without an answer is a gap.
        no_data_secs: Some(30 * MINUTE),
    },
    DefaultRule {
        key: "failed_ci_run",
        kinds: &[kinds::REPOSITORY],
        name: "Failed CI run",
        description: "The latest CI run on this repository failed. Open the run \
            in the Deploys tab to see which job and step failed.",
        // The conclusion of the newest workflow run.
        signal: "ci.last_conclusion",
        condition: DefaultCondition::StateIs(&["failure", "timed_out"]),
        hold_secs: 0,
        severity: Severity::Warning,
        repeat_secs: 0,
        no_data_secs: None,
    },
    DefaultRule {
        key: "critical_dependency_alert",
        kinds: &[kinds::REPOSITORY],
        name: "Critical dependency alert",
        description: "This repository has an open dependency alert of critical \
            severity. Check the Security tab for the package and the version \
            that fixes it.",
        signal: "security.critical_dependency_alerts",
        // Any open critical alert counts.
        condition: DefaultCondition::Above(0.0),
        hold_secs: 0,
        severity: Severity::Critical,
        // Fixing it takes a release; a daily reminder keeps it visible.
        repeat_secs: DAY,
        no_data_secs: None,
    },
    DefaultRule {
        key: "error_spike",
        kinds: &[kinds::ERROR_PROJECT],
        name: "Error spike",
        description: "This app reported more than 50 errors in five minutes. \
            Check the Errors tab for the issue that grew and the release it \
            started with.",
        signal: "errors.events_5m",
        // Sized for a small app; a bad deploy usually sends hundreds. A busy
        // app needs a higher value.
        condition: DefaultCondition::Above(50.0),
        // The signal already counts over five minutes.
        hold_secs: 0,
        severity: Severity::Warning,
        repeat_secs: HOUR,
        no_data_secs: Some(15 * MINUTE),
    },
    DefaultRule {
        key: "new_issue",
        kinds: &[kinds::ERROR_PROJECT],
        name: "New issue",
        description: "This app reported an error that was not seen before. Open \
            the issue in the Errors tab to read its stack trace and decide \
            whether to fix or ignore it.",
        // The id of the newest issue.
        signal: "errors.newest_issue",
        condition: DefaultCondition::Changed,
        hold_secs: 0,
        severity: Severity::Warning,
        repeat_secs: 0,
        no_data_secs: None,
    },
    DefaultRule {
        key: "regression",
        kinds: &[kinds::ERROR_PROJECT],
        name: "Regression",
        description: "An error that was marked as resolved happened again. \
            Check the Errors tab for the release that brought it back.",
        // The id and count of the newest reopened issue.
        signal: "errors.newest_regression",
        condition: DefaultCondition::Changed,
        hold_secs: 0,
        severity: Severity::Warning,
        repeat_secs: 0,
        no_data_secs: None,
    },
];

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{ComponentKind, Signal};
    use crate::rules::SubjectId;
    use std::collections::BTreeSet;

    #[test]
    fn every_kind_of_component_gets_rules_without_input() {
        let keys = ComponentKind::all()
            .map(KindKey::from)
            .chain([KindKey::new(kinds::HOST)]);
        for kind in keys {
            let scope = Scope::Component {
                component: SubjectId::new("c1"),
            };
            let rules = default_rules(&kind, &scope);
            assert!(!rules.is_empty(), "{kind} has no default rule");
            for rule in rules {
                assert!(rule.enabled);
                assert_eq!(rule.scope, scope);
            }
        }
    }

    #[test]
    fn every_rule_kind_is_a_component_kind_or_the_host() {
        for row in DEFAULT_RULES {
            for kind in row.kinds {
                let known = *kind == kinds::HOST || ComponentKind::parse(kind).is_some();
                assert!(known, "{}: {kind}", row.key);
            }
        }
    }

    #[test]
    fn a_rule_signal_with_a_model_name_is_the_model_signal() {
        let memory = DEFAULT_RULES
            .iter()
            .find(|row| row.key == "memory_pressure")
            .unwrap();
        assert_eq!(
            SignalName::new(memory.signal),
            SignalName::from(Signal::MemoryPressure)
        );
    }

    #[test]
    fn keys_are_unique_and_descriptions_are_full_sentences() {
        let keys: BTreeSet<_> = DEFAULT_RULES.iter().map(|row| row.key).collect();
        assert_eq!(keys.len(), DEFAULT_RULES.len());
        for row in DEFAULT_RULES {
            assert!(row.description.ends_with('.'), "{}", row.key);
            assert!(row.description.contains("Check") || row.description.contains("Open"));
            assert!(!row.description.contains("  "), "{}", row.key);
        }
    }

    #[test]
    fn the_rules_of_two_components_have_different_ids() {
        let kind = KindKey::new(kinds::CONTAINER);
        let first = default_rules(
            &kind,
            &Scope::Component {
                component: SubjectId::new("a"),
            },
        );
        let second = default_rules(
            &kind,
            &Scope::Component {
                component: SubjectId::new("b"),
            },
        );
        assert_ne!(first[0].id, second[0].id);
    }

    #[test]
    fn an_unknown_kind_has_no_default_rules() {
        let scope = Scope::Component {
            component: SubjectId::new("c1"),
        };
        assert!(default_rules(&KindKey::new("mainframe"), &scope).is_empty());
    }
}
