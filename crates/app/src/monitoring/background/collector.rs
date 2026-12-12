//! The collector of the background mode: the app's collector, with the
//! plan cut to what an enabled rule needs and the hosts that would need
//! the user marked and left out.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::sync::{Arc, Mutex};

use tokio::sync::watch;

use crate::monitoring::alerts::{parse_rule, COMPONENT_SIGNALS, HOST_SIGNALS};
use crate::monitoring::scheduler::{Access, Collector, HostPlan, ReadError, ReadFuture};
use crate::monitoring::views::WatchScope;
use crate::App;

/// What the enabled rules of the background apps read from hosts.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Needs {
    /// Components with an enabled rule on a host signal.
    pub components: HashSet<String>,
    /// Hosts with an enabled host rule.
    pub hosts: HashSet<String>,
}

/// The needs of the given apps, read again on every plan.
pub(crate) type NeedsFn = Arc<dyn Fn(&BTreeSet<String>) -> Needs + Send + Sync>;

/// Hosts left out until the next start, with the reason.
pub(crate) type Marks = Arc<Mutex<BTreeMap<String, String>>>;

/// The needs from the stored rules of `apps`.
pub(crate) fn needs(app: &App, apps: &BTreeSet<String>) -> Needs {
    let mut needs = Needs::default();
    let Ok(rows) = app.state.db.lock().unwrap().list_rules(None) else {
        return needs;
    };
    for row in rows.iter().filter(|r| apps.contains(&r.app_id)) {
        let Ok(rule) = parse_rule(row) else { continue };
        if !rule.enabled {
            continue;
        }
        let signal = rule.signal.as_str();
        match (&row.component_id, &row.host_id) {
            (Some(component), _) if COMPONENT_SIGNALS.contains(&signal) => {
                needs.components.insert(component.clone());
            }
            (None, Some(host)) if HOST_SIGNALS.contains(&signal) => {
                needs.hosts.insert(host.clone());
            }
            _ => {}
        }
    }
    needs
}

pub(super) struct Filtered {
    pub inner: Arc<dyn Collector>,
    pub needs: NeedsFn,
    pub marks: Marks,
}

fn mark(marks: &Marks, host_id: &str, reason: &str) {
    marks
        .lock()
        .unwrap()
        .insert(host_id.to_string(), reason.to_string());
}

impl Collector for Filtered {
    fn plan(&self, scope: &WatchScope) -> Vec<HostPlan> {
        let WatchScope::App { app_id } = scope else {
            return Vec::new();
        };
        let needs = (self.needs)(&BTreeSet::from([app_id.clone()]));
        let marks = self.marks.lock().unwrap().clone();
        self.inner
            .plan(scope)
            .into_iter()
            .filter(|plan| !marks.contains_key(&plan.host_id))
            .filter_map(|mut plan| {
                plan.components
                    .retain(|(component, _)| needs.components.contains(component));
                let keep = !plan.components.is_empty() || needs.hosts.contains(&plan.host_id);
                keep.then_some(plan)
            })
            .collect()
    }

    fn access(&self, host_id: &str) -> Access {
        let access = self.inner.access(host_id);
        if let Access::NeedsUser(reason) = &access {
            mark(&self.marks, host_id, reason);
        }
        access
    }

    fn read(&self, host_id: &str, script: String, cancel: watch::Receiver<bool>) -> ReadFuture {
        let read = self.inner.read(host_id, script, cancel);
        let marks = self.marks.clone();
        let host_id = host_id.to_string();
        Box::pin(async move {
            let result = read.await;
            // A host key that changed since it was trusted comes back from
            // the connect as "needs the user".
            if let Err(ReadError::NeedsUser(reason)) = &result {
                mark(&marks, &host_id, reason);
            }
            result
        })
    }
}
