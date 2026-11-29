//! Watch (WF-IMPL-11, ADR-034): while the user keeps it on, the open workflow's read-only
//! health checks run again every 30 s to 5 min, one exec per connected host per round, and
//! GitHub is asked again about each repository node that has its settings and token
//! (WF-IMPL-17; a workflow with only repository nodes gets rounds too). Rounds
//! run only while the Workflows section is on screen: another section or tab, or a minimised
//! window, stops the timer (it starts again when Workflows is back), and opening another
//! workflow turns Watch off. A round never connects a host, never starts while a check of the
//! previous one is still running, and never runs `check.sh` or `apply.sh`.

use std::collections::HashSet;
use std::rc::Rc;
use std::time::{Duration, Instant};

use slint::{ComponentHandle, ModelRc, SharedString, VecModel};

use crate::App;

/// The intervals on offer: (seconds, label).
pub const CHOICES: [(u64, &str); 4] = [
    (30, "Every 30 seconds"),
    (60, "Every minute"),
    (120, "Every 2 minutes"),
    (300, "Every 5 minutes"),
];
/// Every minute.
pub const DEFAULT_CHOICE: usize = 1;

/// The interval of choice `index`; an index out of range means the default.
pub fn interval(index: usize) -> Duration {
    let (secs, _) = CHOICES
        .get(index)
        .copied()
        .unwrap_or(CHOICES[DEFAULT_CHOICE]);
    Duration::from_secs(secs)
}

/// Whether the Workflows section shows an open workflow right now: Home in front on that
/// section and the window not minimised. Nothing may be asked of a host or GitHub otherwise.
pub fn on_screen(open: bool, on_home: bool, section: &str, minimized: bool) -> bool {
    open && on_home && section == "workflows" && !minimized
}

/// The hosts of the next round: every host that runs a checked node and is connected, once.
/// `None` while any of them is still being checked, so rounds never overlap.
pub fn round_hosts(
    service_hosts: &[String],
    connected: impl Fn(&str) -> bool,
    busy: &HashSet<String>,
) -> Option<Vec<String>> {
    let mut out: Vec<String> = Vec::new();
    for host in service_hosts {
        if busy.contains(host) {
            return None;
        }
        if connected(host) && !out.contains(host) {
            out.push(host.clone());
        }
    }
    Some(out)
}

/// What the Watch section says under its switch. `hosts` counts the connected hosts of the
/// round and `repos` the GitHub repository nodes it asks about.
pub fn status_text(on: bool, running: bool, hosts: usize, repos: usize, index: usize) -> String {
    let every = CHOICES
        .get(index)
        .map_or("every minute", |(_, label)| label)
        .to_lowercase();
    if repos > 0 {
        return repo_status_text(on, running, hosts, repos, &every);
    }
    match (on, running) {
        (false, _) => "Runs the read-only health checks again on connected hosts while this section is on screen. It never connects a host and never changes anything.".into(),
        (true, false) => "Paused: rounds run only while this section is on screen.".into(),
        (true, true) if hosts == 0 => format!("On, {every}. No host of this workflow is connected, so nothing is checked; Watch never connects one."),
        (true, true) => format!(
            "On, {every}: {hosts} connected host{} checked, one read-only command each, while this section is on screen.",
            if hosts == 1 { "" } else { "s" }
        ),
    }
}

/// The same for a workflow with repository nodes.
fn repo_status_text(on: bool, running: bool, hosts: usize, repos: usize, every: &str) -> String {
    match (on, running) {
        (false, _) => "Checks again while this section is on screen: the read-only health checks on connected hosts, and the newest commit and CI result of each GitHub repository, asked from this PC. It never connects a host and never changes anything.".into(),
        (true, false) => "Paused: rounds run only while this section is on screen.".into(),
        (true, true) => {
            let plural = |n: usize| if n == 1 { "" } else { "s" };
            let hosts = match hosts {
                0 => String::new(),
                n => format!(" {n} connected host{} (one read-only command each) and", plural(n)),
            };
            format!(
                "On, {every}:{hosts} {repos} GitHub repositor{} (asked from this PC) checked, while this section is on screen.",
                if repos == 1 { "y" } else { "ies" }
            )
        }
    }
}

impl App {
    /// The Watch switch.
    pub(super) fn workflows_watch_toggle(self: &Rc<Self>, on: bool) {
        self.wf.watch_on.set(on);
        if on {
            // The first round right away, then on the timer.
            self.wf.watch_last.set(None);
        }
        self.workflows_watch_sync();
    }

    /// The interval picker.
    pub(super) fn workflows_watch_pick(self: &Rc<Self>, index: i32) {
        let index = usize::try_from(index).unwrap_or(DEFAULT_CHOICE);
        self.wf.watch_choice.set(index.min(CHOICES.len() - 1));
        // A new interval restarts the timer.
        self.wf.watch_timer.stop();
        self.workflows_watch_sync();
    }

    /// Watch off, for another workflow opened or the open one deleted.
    pub(super) fn workflows_watch_off(&self) {
        self.wf.watch_on.set(false);
        self.wf.watch_last.set(None);
        self.wf.watch_timer.stop();
    }

    /// Starts or stops the round timer to match what is on screen. Called whenever the
    /// section, the tab in front, the window's minimised state or the switch changes.
    pub(crate) fn workflows_watch_sync(self: &Rc<Self>) {
        if self.workflows_watch_may_run() {
            let every = interval(self.wf.watch_choice.get());
            if !self.wf.watch_timer.running() {
                let app = Rc::downgrade(self);
                self.wf
                    .watch_timer
                    .start(slint::TimerMode::Repeated, every, move || {
                        if let Some(app) = app.upgrade() {
                            app.workflows_watch_round();
                        }
                    });
            }
            // Back on screen after a pause longer than the interval: check now.
            let due = self
                .wf
                .watch_last
                .get()
                .is_none_or(|at| at.elapsed() >= every);
            if due {
                self.workflows_watch_round();
            }
        } else {
            self.wf.watch_timer.stop();
        }
        // A GitHub sign-in waits only while Workflows is on screen.
        self.workflows_account_screen();
        // A run that ended while Workflows was away asks GitHub once it is back.
        self.workflows_repo_flush();
        self.workflows_fill_watch();
    }

    fn workflows_watch_may_run(&self) -> bool {
        self.wf.watch_on.get() && self.workflows_on_screen()
    }

    /// Whether the Workflows section shows an open workflow now (see [`on_screen`]).
    pub(super) fn workflows_on_screen(&self) -> bool {
        let Some(ui) = self.ui.upgrade() else {
            return false;
        };
        on_screen(
            self.wf.open.borrow().is_some(),
            self.active.get() < 0,
            &ui.global::<crate::Nav>().get_section(),
            crate::platform::is_minimized(ui.window()),
        )
    }

    /// The GitHub repository nodes of the open workflow that may be asked, in node order.
    fn workflows_watch_repos(&self) -> Vec<String> {
        match self.wf.open.borrow().as_ref() {
            Some(o) => super::repo::checkable_ids(
                &o.graph,
                senvakara_app::catalog(),
                self.wf.account.signed_in(),
            ),
            None => Vec::new(),
        }
    }

    /// The hosts that run a checked node of the open workflow, in node order.
    fn workflows_watch_hosts(&self) -> Vec<String> {
        let open = self.wf.open.borrow();
        let Some(o) = open.as_ref() else {
            return Vec::new();
        };
        o.graph
            .nodes
            .iter()
            .filter_map(|n| super::service::service_host(&o.graph, n))
            .collect()
    }

    fn workflows_host_connected(&self, host: &str) -> bool {
        self.wf
            .machines
            .borrow()
            .hosts
            .get(host)
            .is_some_and(|m| m.reachable)
    }

    /// One round: each connected host once, over its open connection. Skipped while a check
    /// of the last round (or a Refresh) is still running.
    fn workflows_watch_round(self: &Rc<Self>) {
        // The timer may fire once more after the screen changed under it.
        if !self.workflows_watch_may_run() {
            self.wf.watch_timer.stop();
            self.workflows_fill_watch();
            return;
        }
        let hosts = self.workflows_watch_hosts();
        let busy = self.wf.health_busy.borrow().clone();
        let repos = self.workflows_watch_repos();
        let repo_busy = self.wf.repo_busy.borrow().clone();
        // Any check of the last round or a Refresh still running skips the whole round.
        let (Some(round), Some(repo_round)) = (
            round_hosts(&hosts, |h| self.workflows_host_connected(h), &busy),
            super::repo::round(&repos, &repo_busy),
        ) else {
            return;
        };
        self.wf.watch_last.set(Some(Instant::now()));
        for host in round {
            self.workflows_health_check(host, false);
        }
        self.workflows_repo_ask(repo_round);
        self.workflows_fill_watch();
    }

    /// The Watch section of the workflow panel.
    pub(super) fn workflows_fill_watch(&self) {
        let hosts = self.workflows_watch_hosts();
        let connected = round_hosts(
            &hosts,
            |h| self.workflows_host_connected(h),
            &HashSet::new(),
        )
        .map_or(0, |list| list.len());
        let repos = self.workflows_watch_repos().len();
        let any_repo = match self.wf.open.borrow().as_ref() {
            Some(o) => o
                .graph
                .nodes
                .iter()
                .any(|n| super::repo::is_repo(senvakara_app::catalog(), n)),
            None => false,
        };
        let on = self.wf.watch_on.get();
        let index = self.wf.watch_choice.get();
        let status = status_text(on, self.wf.watch_timer.running(), connected, repos, index);
        let label = match (hosts.is_empty(), any_repo) {
            (false, true) => "Watch services and repositories",
            (true, true) => "Watch repositories",
            _ => "Watch services",
        };
        self.with_view(|v| {
            v.set_watch_label(label.into());
            v.set_watch_shown(!hosts.is_empty() || any_repo);
            v.set_watch_on(on);
            v.set_watch_index(index as i32);
            v.set_watch_status(status.into());
        });
    }

    /// The labels of the interval picker; set once.
    pub(super) fn workflows_watch_init(&self) {
        let labels: Vec<SharedString> = CHOICES.iter().map(|(_, l)| (*l).into()).collect();
        self.wf.watch_choice.set(DEFAULT_CHOICE);
        self.with_view(|v| {
            v.set_watch_choices(ModelRc::new(VecModel::from(labels)));
            v.set_watch_index(DEFAULT_CHOICE as i32);
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_round_takes_connected_hosts_once_and_waits_for_the_last_one() {
        let hosts: Vec<String> = ["a", "b", "a", "c"].iter().map(|s| s.to_string()).collect();
        let connected = |h: &str| h != "c";
        assert_eq!(
            round_hosts(&hosts, connected, &HashSet::new()),
            Some(vec!["a".to_string(), "b".to_string()])
        );
        let busy: HashSet<String> = HashSet::from(["b".to_string()]);
        assert_eq!(round_hosts(&hosts, connected, &busy), None, "no overlap");
        // A busy host that is not part of the workflow does not hold the round.
        let other: HashSet<String> = HashSet::from(["z".to_string()]);
        assert!(round_hosts(&hosts, connected, &other).is_some());
    }

    #[test]
    fn intervals_run_from_30_seconds_to_5_minutes() {
        assert_eq!(interval(0), Duration::from_secs(30));
        assert_eq!(interval(DEFAULT_CHOICE), Duration::from_secs(60));
        assert_eq!(interval(CHOICES.len() - 1), Duration::from_secs(300));
        assert_eq!(interval(99), Duration::from_secs(60));
    }

    #[test]
    fn the_status_says_whether_and_how_often_it_checks() {
        assert!(status_text(false, false, 0, 0, 1).contains("never connects"));
        assert!(status_text(true, false, 2, 0, 1).starts_with("Paused"));
        assert_eq!(
            status_text(true, true, 3, 0, 0),
            "On, every 30 seconds: 3 connected hosts checked, one read-only command each, while this section is on screen."
        );
        assert!(status_text(true, true, 0, 0, 3).contains("No host of this workflow is connected"));
    }

    #[test]
    fn the_status_names_repositories_when_the_workflow_has_them() {
        assert!(status_text(false, false, 0, 1, 1).contains("GitHub repository"));
        assert_eq!(
            status_text(true, true, 0, 1, 1),
            "On, every minute: 1 GitHub repository (asked from this PC) checked, while this section is on screen."
        );
        assert_eq!(
            status_text(true, true, 2, 3, 0),
            "On, every 30 seconds: 2 connected hosts (one read-only command each) and 3 GitHub repositories (asked from this PC) checked, while this section is on screen."
        );
        assert!(status_text(true, false, 0, 2, 1).starts_with("Paused"));
    }

    #[test]
    fn watch_runs_only_on_the_workflows_section_in_front() {
        assert!(on_screen(true, true, "workflows", false));
        assert!(!on_screen(false, true, "workflows", false), "none open");
        assert!(!on_screen(true, false, "workflows", false), "a tab");
        assert!(!on_screen(true, true, "settings", false), "other section");
        assert!(!on_screen(true, true, "workflows", true), "minimised");
    }
}
