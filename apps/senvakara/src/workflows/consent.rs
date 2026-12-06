//! The run confirmation (WF-PROD-21, -23, -24): what will run and where, named node by node, the
//! preflight's warnings and notes above the facts, the risk of each node at Medium or High with
//! its reasons and the overall risk as a word with its shape. A dry run needs no risk line and
//! says that nothing will be changed. The wording is pure (`consent`); `workflows_confirm`
//! gathers what it needs from the open graph and the backend.

use std::rc::Rc;

use senvakara_app::workflow::{host_of_node, Binding, ParamValue, Risk, COPY_FILES};

use super::notes;
use super::preflight::CheckRow;
use super::scope::{Part, Scope};
use super::view::title_of;
use crate::confirm::Extras;
use crate::inventory::fact;
use crate::{App, ConfirmNote, KeyValue, Pending, Question};

/// Steps listed one by one in the confirmation; more are counted.
const LISTED_STEPS: usize = 12;

/// The risk of one node of the run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RiskLine {
    pub title: String,
    pub level: Risk,
    pub reasons: Vec<&'static str>,
}

/// What the confirmation is built from.
#[derive(Debug, Clone, Default)]
pub struct Ask {
    pub name: String,
    pub scope: Option<Scope>,
    /// The title of the node a node run starts at.
    pub node: String,
    pub machines: Vec<String>,
    /// Each covered step worded with its machine, in run order.
    pub steps: Vec<String>,
    /// Facts about single steps (GitHub keys, upstream services, safety nets, SSH ports).
    pub other: Vec<(String, String)>,
    /// The preflight's warnings and notes.
    pub checks: Vec<CheckRow>,
    /// The risk of each covered node.
    pub risks: Vec<RiskLine>,
    /// Covered steps that run as root.
    pub root: usize,
}

/// The confirmation as the dialog shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Consent {
    pub title: String,
    pub body: String,
    pub confirm: String,
    pub danger: bool,
    pub facts: Vec<(String, String)>,
    /// (tone, word, sentence) of each finding, above the facts.
    pub notes: Vec<(String, String, String)>,
    /// (tone, word): "High risk"; `None` for a dry run.
    pub risk: Option<(String, String)>,
    pub warning: String,
}

/// (tone, word) of a risk level.
pub fn risk_word(level: Risk) -> (&'static str, &'static str) {
    let tone = match level {
        Risk::Low => "live",
        Risk::Medium | Risk::High => "attention",
    };
    (tone, level.label())
}

fn steps_word(n: usize) -> String {
    if n == 1 {
        "1 step".into()
    } else {
        format!("{n} steps")
    }
}

/// The confirmation for `ask`.
pub fn consent(ask: &Ask) -> Consent {
    let scope = ask.scope.clone().unwrap_or(Scope::Full);
    let (name, node, n) = (&ask.name, &ask.node, ask.steps.len());
    let (title, body, reach) = match &scope {
        Scope::Full => (
            format!("Run {name}?"),
            "Your changes are saved first. A failed step skips the steps that wait for it, and Cancel ends the running script and everything it started.".to_string(),
            format!("Every step ({})", steps_word(n)),
        ),
        Scope::Check => (
            format!("Check {name}?"),
            "Only the read-only checks run. Nothing will be changed on any host: each step says whether a run would change something.".to_string(),
            format!("The check of every step ({}); nothing is changed", steps_word(n)),
        ),
        // Running one node as a part is the same as running it alone.
        Scope::Only(_)
        | Scope::Steps {
            part: Part::Node,
            dry: false,
            ..
        } => (
            format!("Run {node} only?"),
            format!("Only {node} runs. The steps before and after it do not run."),
            format!("Only {node} (1 step)"),
        ),
        Scope::FromHere(_) => (
            format!("Run {name} from {node}?"),
            format!("{node} runs, then every step that waits for it. Steps before it do not run."),
            match n.saturating_sub(1) {
                0 => format!("{node} only; nothing waits for it"),
                rest => format!("{node} and the {} that wait for it", steps_word(rest)),
            },
        ),
        Scope::Steps { part, dry, .. } => {
            // What the run is called, its steps in a sentence and at the start of one.
            let (named, these, lead) = match part {
                Part::Node => (node.clone(), node.clone(), node.clone()),
                Part::Frame(frame) => (
                    format!("the frame {frame}"),
                    format!("the steps in {frame}"),
                    format!("The steps in {frame}"),
                ),
                Part::Selection => (
                    "the selected nodes".to_string(),
                    "the selected steps".to_string(),
                    "The selected steps".to_string(),
                ),
            };
            if *dry {
                (
                    format!("Check {named}?"),
                    format!("Only the read-only checks of {these} run. Nothing will be changed on any host: each step says whether a run would change something."),
                    format!("The check of {these} ({}); nothing is changed", steps_word(n)),
                )
            } else {
                (
                    format!("Run {named}?"),
                    format!("Only {these} run, in run order. The other steps do not run."),
                    format!("{lead} ({})", steps_word(n)),
                )
            }
        }
        Scope::Retry(_) => (
            format!("Retry the failed steps of {name}?"),
            "The steps that failed in that run run again, then every step that waits for them. Steps that succeeded then are left out.".to_string(),
            format!("{}: what failed and what waits for it", steps_word(n)),
        ),
    };
    let mut facts = vec![
        ("Runs on".to_string(), ask.machines.join(", ")),
        ("Scope".to_string(), reach),
    ];
    for (i, step) in ask.steps.iter().take(LISTED_STEPS).enumerate() {
        facts.push((format!("Step {}", i + 1), step.clone()));
    }
    if n > LISTED_STEPS {
        facts.push(("More".into(), format!("{} more steps", n - LISTED_STEPS)));
    }
    let dry = scope.dry();
    let overall = ask.risks.iter().map(|r| r.level).max().unwrap_or(Risk::Low);
    if !dry {
        for line in ask.risks.iter().filter(|r| r.level >= Risk::Medium) {
            facts.push((
                "Risk".into(),
                format!(
                    "{}: {} ({})",
                    line.title,
                    line.level.label(),
                    line.reasons.join("; ")
                ),
            ));
        }
    }
    facts.extend(ask.other.iter().cloned());
    let notes = ask
        .checks
        .iter()
        .map(|c| {
            (
                c.tone.to_string(),
                c.word.to_string(),
                format!("{}: {}", c.place, c.text),
            )
        })
        .collect();
    let high = !dry && overall == Risk::High;
    let confirm = if dry {
        "Check"
    } else if high {
        "Run, I understand the risk"
    } else {
        "Run"
    };
    let warning = if dry || ask.root == 0 {
        String::new()
    } else {
        let lead = match ask.root {
            1 => "1 step runs".to_string(),
            n => format!("{n} steps run"),
        };
        format!("{lead} as root through sudo. Each script is shown in its node before you run it.")
    };
    Consent {
        title,
        body,
        confirm: confirm.into(),
        danger: high,
        facts,
        notes,
        risk: (!dry).then(|| {
            let (tone, word) = risk_word(overall);
            (tone.to_string(), word.to_string())
        }),
        warning,
    }
}

impl App {
    /// The preflight passed: asks with every node of `scope` named, the findings `checks` and
    /// the risk. Accepting starts the run (`workflows_start`).
    pub(super) fn workflows_confirm(self: &Rc<Self>, scope: Scope, checks: Vec<CheckRow>) {
        let Some(plan) = self.workflows_plan() else {
            return;
        };
        let (id, name, graph) = match self.wf.open.borrow().as_ref() {
            Some(o) => (o.id.clone(), o.name.clone(), o.graph.clone()),
            None => return,
        };
        let catalog = senvakara_app::catalog();
        let covered = scope.covered(&plan, self.workflows_retry_sets(&scope));
        let steps: Vec<_> = plan
            .steps
            .iter()
            .zip(&covered)
            .filter(|(_, on)| **on)
            .map(|(step, _)| step)
            .collect();
        let title = |node: &str| {
            graph
                .node(node)
                .map(|n| title_of(n, catalog))
                .unwrap_or_default()
        };
        let mut ask = Ask {
            name,
            node: scope.node().map(&title).unwrap_or_default(),
            checks,
            root: steps.iter().filter(|s| s.needs_root).count(),
            ..Ask::default()
        };
        for step in &steps {
            let machine = self.machine_name(&step.target);
            if !ask.machines.contains(&machine) {
                ask.machines.push(machine.clone());
            }
            // A monitoring step only reads (WF-IMPL-10); a repository step only asks GitHub; a
            // deploy step adds a key to the repository first (WF-IMPL-15, WF-IMPL-16).
            let kind = notes::kind_of(catalog, &step.module, step.needs_root);
            ask.steps
                .push(notes::step_line(&title(&step.id), &machine, kind));
        }
        if !scope.dry() {
            // The risk of the nodes that run (WF-PROD-24); a workflow with problems has none.
            if let Ok((_, risks)) = self.backend.workflow_risk(&id) {
                ask.risks = risks
                    .into_iter()
                    .filter(|r| steps.iter().any(|s| s.id == r.node_id))
                    .map(|r| RiskLine {
                        title: title(&r.node_id),
                        level: r.level,
                        reasons: r.reasons,
                    })
                    .collect();
            }
            ask.other = self.workflows_step_facts(&graph, &steps);
        }
        ask.scope = Some(scope.clone());
        let consent = consent(&ask);
        let facts: Vec<KeyValue> = consent
            .facts
            .iter()
            .map(|(key, value)| fact(key, value.clone(), false))
            .collect();
        let extras = Extras {
            notes: consent
                .notes
                .iter()
                .map(|(tone, word, text)| ConfirmNote {
                    tone: tone.into(),
                    word: word.into(),
                    text: text.into(),
                })
                .collect(),
            risk: consent.risk.clone(),
        };
        self.ask_with_extras(
            Question {
                title: consent.title,
                body: consent.body,
                confirm: consent.confirm,
                danger: consent.danger,
            },
            facts,
            &consent.warning,
            extras,
            Pending::RunWorkflow(scope),
        );
    }

    /// Facts about single steps a run changes outside the step itself: a deploy key on GitHub,
    /// a service upstream that is not running, a guard's safety net and a moving SSH port.
    fn workflows_step_facts(
        &self,
        graph: &senvakara_app::Workflow,
        steps: &[&senvakara_app::workflow::CheckedNode],
    ) -> Vec<(String, String)> {
        let catalog = senvakara_app::catalog();
        let title = |id: &str| {
            graph
                .node(id)
                .map(|n| title_of(n, catalog))
                .unwrap_or_default()
        };
        let mut facts = Vec::new();
        // A deploy adds a key to the repository on GitHub: a change outside this PC and the hosts.
        for step in steps {
            if notes::kind_of(catalog, &step.module, step.needs_root) != notes::Kind::Deploy {
                continue;
            }
            let repo = step
                .source
                .as_deref()
                .and_then(|source| notes::repo_of(graph, source));
            facts.push((
                "GitHub".into(),
                notes::deploy_key_line(&title(&step.id), repo.as_deref()),
            ));
        }
        // A Copy files step moves files between two hosts through this PC (WF-PROD-35): both
        // hosts are named, and that it is verified.
        for step in steps.iter().filter(|s| s.module == COPY_FILES) {
            let from = match step.params.get("from_host") {
                Some(ParamValue::Text(anchor)) => host_of_node(graph, anchor),
                _ => None,
            };
            let from = from.map_or_else(
                || "a host that is not chosen".to_string(),
                |host| {
                    self.machine_name(&Binding::Host {
                        host_id: host.to_string(),
                    })
                },
            );
            let (key, text) = super::copy_node::copy_fact(
                &title(&step.id),
                &from,
                &self.machine_name(&step.target),
            );
            facts.push((key, text));
        }
        // A step whose service upstream was not running at its last check (WF-IMPL-09).
        let upstream = self.workflows_upstream(graph);
        let ci = self.workflows_ci_words();
        for step in steps {
            if let Some(issues) = upstream.get(&step.id) {
                let line = super::upstream::run_fact(graph, catalog, &step.id, issues, &ci);
                facts.push(("Upstream".into(), line));
            }
        }
        // Guarded steps (SSH, firewall) and a moving SSH port are named before the run (plan
        // WF §4): confirming the run is the confirmation that Hosts follows the new port.
        for step in steps {
            let Some(guard) = catalog
                .get(&step.module)
                .and_then(|m| m.manifest.guard.as_ref())
            else {
                continue;
            };
            let machine = self.machine_name(&step.target);
            facts.push((
                "Safety net".into(),
                format!(
                    "{}: {machine} undoes it by itself after {} s unless Senvakara signs in again",
                    title(&step.id),
                    guard.rollback_secs
                ),
            ));
            let new_port = guard
                .port_param
                .as_ref()
                .and_then(|p| step.params.get(p))
                .and_then(|v| match v {
                    senvakara_app::workflow::ParamValue::Int(n) => u16::try_from(*n).ok(),
                    _ => None,
                });
            let current = match &step.target {
                Binding::Host { host_id } => {
                    self.inv.host(host_id).and_then(|h| h.ssh).map(|s| s.port)
                }
                _ => None,
            };
            if let (Some(port), Some(current)) = (new_port, current) {
                if port != current {
                    facts.push((
                        "SSH port".into(),
                        format!("{machine} moves from port {current} to {port}; Hosts is updated once Senvakara signed in on {port}"),
                    ));
                }
            }
        }
        facts
    }
}

#[cfg(test)]
mod tests;
