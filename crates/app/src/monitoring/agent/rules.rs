//! The app's rules on a host's agent (`docs/API.md` §12.9, ADR-048): the
//! enabled rules that concern the host go to its agent with `rules.put`
//! and a version, the agent says which it cannot feed (`unsupported`), and
//! the rest are left to it. Acknowledging or muting an alert of such a
//! rule in the desktop is forwarded to the agent.
//!
//! Subjects, translated from each rule's one desktop subject:
//!
//! | Rule of                 | Agent subjects                               |
//! |-------------------------|----------------------------------------------|
//! | a host, `disk.used_percent` | not pushed: the desktop keeps it         |
//! | a host, any other signal | `host`, so `pressure.memory` of `memory_pressure` does not judge every unit |
//! | a systemd unit          | `unit:<unit>`                                |
//! | a container             | `container:<first 12 hex digits>`            |
//! | anything else           | not pushed: the desktop keeps it             |
//!
//! The disk rule stays here because the two sides judge different
//! subjects: the desktop the root file system as the host's one subject,
//! the agent every disk on its own (`disk:<device>`). An alert one side
//! announced could not be handed to the other, so it would be announced
//! twice and left open on one side when the rule changes hands.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use senvakara_monitor_core::protocol::{
    AlertAckParams, AlertChangeAnswer, AlertMuteParams, HostRule, Request, RulesGetAnswer,
    RulesPutAnswer, RulesPutParams, MAX_HOST_RULES,
};
use senvakara_monitor_core::rules::{RuleId, SubjectId};
use senvakara_monitor_core::scan::Locator;
use senvakara_storage::Db;
use sha2::{Digest, Sha256};

use super::client::{AgentClient, CALL_TIMEOUT};
use super::secret::{self, HostSecret};
use super::{reach, state, with_vault};
use crate::monitoring::alerts::parse_rule;
use crate::monitoring::collect;
use crate::state::{db_err, CmdResult};
use crate::App;

/// What the agent took: rule ids with their subjects.
pub(crate) type Delegated = HashMap<String, Option<Vec<String>>>;

/// The outcome of a push.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Pushed {
    pub version: u64,
    pub delegated: Delegated,
    pub unsupported: Vec<String>,
    /// False when the agent already had this set.
    pub sent: bool,
}

/// The agent's subject of a component on its host, `None` for a kind the
/// agent has no series of (Compose project, bare process, site).
pub(crate) fn agent_subject(locator: &Locator) -> Option<String> {
    match locator {
        Locator::Unit(unit) => Some(format!("unit:{unit}")),
        Locator::Container(id) => id.get(..12).map(|short| format!("container:{short}")),
        _ => None,
    }
}

/// The agent subjects of a rule of the host itself, `None` for one the
/// desktop keeps.
fn host_subjects(signal: &str) -> Option<Vec<SubjectId>> {
    (signal != "disk.used_percent").then(|| vec![SubjectId::new("host")])
}

/// The enabled rules that concern `host_id`, by id, as `rules.put` takes
/// them.
pub(crate) fn host_rules(db: &Db, host_id: &str) -> CmdResult<Vec<HostRule>> {
    let components: HashMap<String, Locator> = db
        .list_host_components()
        .map_err(|e| db_err("monitoring", e))?
        .iter()
        .filter(|c| c.host_id.as_deref() == Some(host_id))
        .filter_map(|c| Some((c.id.clone(), collect::locator(c)?.1)))
        .collect();
    let mut out: Vec<HostRule> = Vec::new();
    let mut seen = HashSet::new();
    for row in db.list_rules(None).map_err(|e| db_err("monitoring", e))? {
        let Ok(rule) = parse_rule(&row) else {
            continue;
        };
        if !rule.enabled {
            continue;
        }
        let subjects = if row.host_id.as_deref() == Some(host_id) {
            match host_subjects(rule.signal.as_str()) {
                Some(subjects) => Some(subjects),
                None => continue,
            }
        } else {
            let locator = row.component_id.as_ref().and_then(|c| components.get(c));
            match locator.and_then(agent_subject) {
                Some(subject) => Some(vec![SubjectId::new(subject)]),
                None => continue,
            }
        };
        if seen.insert(rule.id.as_str().to_string()) {
            out.push(HostRule { rule, subjects });
        }
    }
    out.sort_by(|a, b| a.rule.id.as_str().cmp(b.rule.id.as_str()));
    out.truncate(MAX_HOST_RULES);
    Ok(out)
}

/// SHA-256 (hex) of a rule set's JSON.
pub(crate) fn digest(rules: &[HostRule]) -> String {
    let json = serde_json::to_vec(rules).unwrap_or_default();
    Sha256::digest(&json)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn delegated_of(rules: &[HostRule], skip: &HashSet<&str>) -> Delegated {
    rules
        .iter()
        .filter(|r| !skip.contains(r.rule.id.as_str()))
        .map(|r| {
            let subjects = r
                .subjects
                .as_ref()
                .map(|s| s.iter().map(|s| s.as_str().to_string()).collect());
            (r.rule.id.as_str().to_string(), subjects)
        })
        .collect()
}

/// Pushes the host's rules unless the agent already has this set; returns
/// what the agent evaluates. Fails with a sentence.
pub(crate) async fn push(
    app: &App,
    host_id: &str,
    client: &AgentClient,
    secret: &HostSecret,
) -> Result<Pushed, String> {
    let (rules, record) = {
        let db = app.state.db.lock().unwrap();
        let rules = host_rules(&db, host_id).map_err(|e| e.message)?;
        (rules, db.agent_record(host_id).ok().flatten())
    };
    let sha = digest(&rules);
    let (stored, stored_sha) = record.map_or((0, None), |r| (r.rules_version, r.rules_sha256));
    let current: RulesGetAnswer = client
        .call(&Request::RulesGet, CALL_TIMEOUT)
        .await
        .map_err(|e| e.sentence())?;
    let same_set = stored_sha.as_deref() == Some(sha.as_str());
    if same_set && stored > 0 && current.version == stored {
        let unsupported: HashSet<&str> = current
            .rules
            .iter()
            .filter(|r| !r.supported)
            .map(|r| r.id.as_str())
            .collect();
        let missing: HashSet<&str> = rules
            .iter()
            .map(|r| r.rule.id.as_str())
            .filter(|id| !current.rules.iter().any(|r| r.id.as_str() == *id))
            .collect();
        let skip: HashSet<&str> = unsupported.union(&missing).copied().collect();
        return Ok(Pushed {
            version: stored,
            delegated: delegated_of(&rules, &skip),
            unsupported: unsupported.iter().map(|s| s.to_string()).collect(),
            sent: false,
        });
    }
    // The agent may have lost its set (a new store): the same set goes
    // again under the same version, which it accepts; a changed set, or
    // one behind the agent's, gets the next version.
    let version = if same_set && current.version <= stored {
        stored.max(1)
    } else {
        // The agent's number is its word: an absurd one must not overflow.
        stored.max(current.version).saturating_add(1)
    };
    let put = Request::RulesPut(RulesPutParams {
        auth: secret.auth(),
        version,
        rules: rules.clone(),
    });
    let answer: RulesPutAnswer = client
        .call(&put, CALL_TIMEOUT)
        .await
        .map_err(|e| e.sentence())?;
    if let Err(e) = app
        .state
        .db
        .lock()
        .unwrap()
        .save_agent_rules(host_id, answer.version, &sha)
    {
        crate::logging::warn(&format!("monitoring agent: {e}"));
    }
    let skip: HashSet<&str> = answer.unsupported.iter().map(|id| id.as_str()).collect();
    Ok(Pushed {
        version: answer.version,
        delegated: delegated_of(&rules, &skip),
        unsupported: answer
            .unsupported
            .iter()
            .map(|id| id.as_str().to_string())
            .collect(),
        sent: true,
    })
}

/// What the desktop forwards to the agents that evaluate a rule.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Forward {
    Ack,
    /// Mute every subject of the rule on the host until then; `None`
    /// unmutes.
    Mute {
        until_ms: Option<i64>,
    },
}

/// Forwards `what` for `rule_id` to every agent that evaluates it. Best
/// effort, in the background: a failure is logged, never shown as an
/// error of the desktop's own acknowledge or mute.
pub(crate) fn forward(app: &Arc<App>, rule_id: &str, what: Forward) {
    let hosts: Vec<(String, Option<Vec<String>>)> = state(app)
        .hosts
        .lock()
        .unwrap()
        .iter()
        .filter_map(|(host, e)| Some((host.clone(), e.delegated.get(rule_id)?.clone())))
        .collect();
    for (host, subjects) in hosts {
        let (app, rule) = (app.clone(), rule_id.to_string());
        app.rt.clone().spawn(async move {
            if let Err(why) = forward_one(&app, &host, &rule, subjects, what).await {
                crate::logging::warn(&format!(
                    "monitoring agent: an alert change did not reach host {host}: {why}"
                ));
            }
        });
    }
}

async fn forward_one(
    app: &Arc<App>,
    host_id: &str,
    rule: &str,
    subjects: Option<Vec<String>>,
    what: Forward,
) -> Result<(), String> {
    let client = reach(app, host_id, false)
        .await
        .map_err(|status| status.sentence)?;
    let secret = with_vault(app, |vault| secret::saved(vault, host_id))
        .map_err(|e| e.message)?
        .ok_or("no write secret of this host is saved")?;
    let rule_id = RuleId::new(rule);
    match what {
        Forward::Ack => {
            let ack = Request::AlertAck(AlertAckParams {
                auth: secret.auth(),
                rule: rule_id,
                subject: None,
            });
            client
                .call::<AlertChangeAnswer>(&ack, CALL_TIMEOUT)
                .await
                .map_err(|e| e.sentence())?;
        }
        Forward::Mute { until_ms } => {
            // A rule-wide mute on the agent would be undone by the next
            // push, so every subject is muted on its own.
            let subjects = match subjects {
                Some(subjects) => subjects,
                None => {
                    let states: RulesGetAnswer = client
                        .call(&Request::RulesGet, CALL_TIMEOUT)
                        .await
                        .map_err(|e| e.sentence())?;
                    states
                        .states
                        .into_iter()
                        .filter(|s| s.rule.as_str() == rule)
                        .map(|s| s.state.subject.as_str().to_string())
                        .collect()
                }
            };
            for subject in subjects {
                let mute = Request::AlertMute(AlertMuteParams {
                    auth: secret.auth(),
                    rule: rule_id.clone(),
                    subject: Some(SubjectId::new(subject)),
                    until_ms,
                });
                client
                    .call::<AlertChangeAnswer>(&mute, CALL_TIMEOUT)
                    .await
                    .map_err(|e| e.sentence())?;
            }
        }
    }
    Ok(())
}
