//! The sudo password prompt of Workflows (ADR-037, WF-PROD-28). A run, a node action or a
//! Remove that needs root on a host whose password the backend does not remember asks for it
//! first, one host at a time, in run order. What is typed goes straight into a [`Secret`] held
//! here only until the work it was asked for starts (the backend keeps it in its 15-minute,
//! in-memory cache once sudo accepted it); the dialog's field is emptied on submit, so no Slint
//! property keeps it, and it is never logged. A password sudo refuses reopens the prompt for
//! that host. The workflow panel lists the hosts with a remembered password, with Forget; every
//! password is forgotten when the Workflows section closes and when the app exits.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use senvakara_app::workflow::NodeAction;
use senvakara_app::DetailKind;
use senvakara_app::Secret;
use slint::{ModelRc, VecModel};

use super::scope::Scope;
use crate::{App, WfSudoHost};

/// What waits for the passwords the prompt asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum After {
    /// A run in this scope: its preflight goes on.
    Launch(Scope),
    /// A node action the user already confirmed (or one that needs no confirmation).
    Action(String, NodeAction),
    /// The confirmed remove script of a node.
    Remove(String),
    /// A root-only read of a node (firewall rules, recent log lines) the user asked for.
    Detail(String, DetailKind),
}

/// The prompt's queue and what was typed into it.
#[derive(Default)]
pub struct Prompt {
    /// Hosts still to ask, the one asked now first.
    queue: RefCell<Vec<String>>,
    /// Passwords typed for what waits, by host id; handed to it and dropped here.
    typed: RefCell<HashMap<String, Secret>>,
    after: RefCell<Option<After>>,
    /// How many hosts this round of the prompt asks.
    total: Cell<usize>,
}

/// Said when sudo refused the password typed for a host.
pub const REFUSED: &str =
    "sudo did not accept that password. Type it again, or press Esc to cancel.";
/// Said under the field.
pub const KEPT: &str = "Kept in memory for 15 minutes of use and never written to disk.";

/// The hosts to ask for a password, in order: each host of `root_hosts` (where a root step or
/// action runs, in run order) that has neither a remembered password (`cached`) nor one typed
/// already, once.
pub fn prompt_queue(root_hosts: &[String], cached: &[String], typed: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for host in root_hosts {
        if !cached.contains(host) && !typed.contains(host) && !out.contains(host) {
            out.push(host.clone());
        }
    }
    out
}

/// "Host 1 of 3" when more than one host is asked in a row; "" otherwise.
pub fn step_text(asked: usize, total: usize) -> String {
    if total <= 1 {
        String::new()
    } else {
        format!("Host {asked} of {total}")
    }
}

impl App {
    /// Asks for the sudo password of each host of `hosts` that needs one, then runs `after`.
    /// Returns false when no host needs one (the caller goes on at once). `error` is said for
    /// the first host (a password sudo refused).
    pub(super) fn workflows_sudo_ask(
        self: &Rc<Self>,
        after: After,
        hosts: &[String],
        error: &str,
    ) -> bool {
        let cached = self.backend.workflow_sudo_cached();
        let typed: Vec<String> = self.wf.sudo.typed.borrow().keys().cloned().collect();
        let queue = prompt_queue(hosts, &cached, &typed);
        if queue.is_empty() {
            return false;
        }
        self.wf.sudo.total.set(queue.len());
        *self.wf.sudo.queue.borrow_mut() = queue;
        *self.wf.sudo.after.borrow_mut() = Some(after);
        self.workflows_sudo_show(error);
        true
    }

    /// Shows the prompt for the first host of the queue.
    fn workflows_sudo_show(&self, error: &str) {
        let Some(host) = self.wf.sudo.queue.borrow().first().cloned() else {
            return;
        };
        let name = self.inv.host(&host).map_or_else(
            || "a host no longer in Hosts".to_string(),
            |h| h.display_name,
        );
        let left = self.wf.sudo.queue.borrow().len();
        let total = self.wf.sudo.total.get().max(left);
        self.with_view(|v| {
            v.set_sudo_host(name.into());
            v.set_sudo_step(step_text(total - left + 1, total).into());
            v.set_sudo_note(KEPT.into());
        });
        self.workflows_dialog("sudo", error);
    }

    /// The prompt's field was submitted. The text becomes a [`Secret`] at once; the field was
    /// emptied by the dialog.
    pub(super) fn workflows_sudo_submit(self: &Rc<Self>, text: &str) {
        if text.is_empty() {
            self.workflows_dialog(
                "sudo",
                "Type the sudo password of the account Senvakara signs in with, or press Esc to cancel.",
            );
            return;
        }
        let host = {
            let mut queue = self.wf.sudo.queue.borrow_mut();
            if queue.is_empty() {
                None
            } else {
                Some(queue.remove(0))
            }
        };
        let Some(host) = host else {
            self.workflows_sudo_cancel();
            return;
        };
        self.wf
            .sudo
            .typed
            .borrow_mut()
            .insert(host, Secret::new(text.to_string()));
        if !self.wf.sudo.queue.borrow().is_empty() {
            self.workflows_sudo_show("");
            return;
        }
        self.workflows_dialog("", "");
        let after = self.wf.sudo.after.borrow_mut().take();
        match after {
            Some(After::Launch(scope)) => self.workflows_launch(scope),
            Some(After::Action(node, action)) => self.workflows_action_start(&node, action),
            Some(After::Remove(node)) => self.workflows_remove_start(node),
            Some(After::Detail(node, kind)) => self.workflows_root_start(&node, kind),
            None => {}
        }
    }

    /// Esc, Cancel or a click outside: nothing waits any more and nothing typed is kept.
    pub(super) fn workflows_sudo_cancel(&self) {
        self.wf.sudo.queue.borrow_mut().clear();
        self.wf.sudo.typed.borrow_mut().clear();
        self.wf.sudo.after.borrow_mut().take();
        self.workflows_dialog("", "");
    }

    /// The password typed for `host`, handed to the work that asked for it.
    pub(super) fn workflows_sudo_take(&self, host: &str) -> Option<Secret> {
        self.wf.sudo.typed.borrow_mut().remove(host)
    }

    /// Every password typed for the work that asked, by host.
    pub(super) fn workflows_sudo_take_all(&self) -> HashMap<String, Secret> {
        std::mem::take(&mut *self.wf.sudo.typed.borrow_mut())
    }

    /// Forget on one host of the workflow panel's list.
    pub(super) fn workflows_sudo_forget(&self, host: &str) {
        self.backend.workflow_sudo_forget(Some(host));
        self.workflows_fill_sudo_hosts();
    }

    /// Forget all in the workflow panel.
    pub(super) fn workflows_sudo_forget_all(&self) {
        self.backend.workflow_sudo_forget(None);
        self.workflows_fill_sudo_hosts();
    }

    /// The hosts whose password the backend remembers, for the workflow panel.
    pub(super) fn workflows_fill_sudo_hosts(&self) {
        let rows: Vec<WfSudoHost> = self
            .backend
            .workflow_sudo_cached()
            .into_iter()
            .map(|id| WfSudoHost {
                name: self
                    .inv
                    .host(&id)
                    .map_or_else(
                        || "A host no longer in Hosts".to_string(),
                        |h| h.display_name,
                    )
                    .into(),
                id: id.into(),
            })
            .collect();
        self.with_view(|v| v.set_sudo_hosts(ModelRc::new(VecModel::from(rows))));
    }

    /// Another section of Home opened: when it was Workflows, it closed.
    pub(crate) fn workflows_left(&self) {
        if self.wf.shown.replace(false) {
            self.workflows_closed();
        }
    }

    /// The Workflows section closed (another section opened) or the app is exiting: every
    /// remembered password is forgotten and an open prompt is dropped (ADR-037).
    pub(crate) fn workflows_closed(&self) {
        self.backend.workflow_sudo_forget(None);
        if !self.wf.sudo.queue.borrow().is_empty() || self.wf.sudo.after.borrow().is_some() {
            self.workflows_sudo_cancel();
        }
        self.wf.sudo.typed.borrow_mut().clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn only_hosts_without_a_remembered_or_typed_password_are_asked_in_run_order() {
        let root = ids(&["web", "db", "web", "cache"]);
        assert_eq!(prompt_queue(&root, &[], &[]), ids(&["web", "db", "cache"]));
        assert_eq!(
            prompt_queue(&root, &ids(&["db"]), &ids(&["cache"])),
            ids(&["web"])
        );
        assert!(prompt_queue(&root, &ids(&["web", "db", "cache"]), &[]).is_empty());
        assert!(prompt_queue(&[], &[], &[]).is_empty());
    }

    #[test]
    fn a_run_over_several_hosts_says_which_one_is_asked() {
        assert_eq!(step_text(1, 1), "");
        assert_eq!(step_text(2, 3), "Host 2 of 3");
    }
}
