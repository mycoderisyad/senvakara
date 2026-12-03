//! The calls and handlers behind repository nodes: when GitHub is asked, what is kept, and
//! what the canvas and inspector read back. The rules themselves are pure, in the parent.

use std::collections::HashMap;
use std::rc::Rc;
use std::time::Instant;

use senvakara_app::workflow::{HealthState, Node};
use senvakara_app::RepoStatus;

use crate::workflows::posture::age_text;
use crate::workflows::service::health_mark;
use crate::App;

use super::{
    card_line, checkable, due, is_repo, key_of, outcome, panel, stale_ids, words, Entry, Key, Seen,
};

impl App {
    /// The last answer for a node, when it still matches the node's settings.
    pub(in crate::workflows) fn workflows_repo_seen(&self, node_id: &str) -> Option<Seen> {
        self.wf
            .repos
            .borrow()
            .get(node_id)
            .map(|entry| entry.seen.clone())
    }

    /// (tone, word) a card shows for a node whose health is `state`: a repository's words
    /// for a repository node, the service words otherwise.
    pub(in crate::workflows) fn workflows_words(
        &self,
        node_id: &str,
        state: HealthState,
    ) -> (&'static str, String) {
        match self.workflows_repo_seen(node_id) {
            Some(seen) => words(&seen),
            None => {
                let (tone, word) = health_mark(state);
                (tone, word.to_string())
            }
        }
    }

    /// The card line of a repository node, `None` for any other node.
    pub(in crate::workflows) fn workflows_repo_line(&self, node: &Node) -> Option<String> {
        is_repo(senvakara_app::catalog(), node)
            .then(|| card_line(node, self.workflows_repo_seen(&node.id).as_ref()))
    }

    /// Repository nodes by id with their CI word ("CI failed"), for upstream wording.
    pub(in crate::workflows) fn workflows_ci_words(&self) -> HashMap<String, String> {
        self.wf
            .repos
            .borrow()
            .iter()
            .map(|(id, entry)| (id.clone(), words(&entry.seen).1))
            .collect()
    }

    /// Fills the Repository section for the selected node.
    pub(in crate::workflows) fn workflows_fill_repo(&self, node: &Node) {
        let catalog = senvakara_app::catalog();
        if !is_repo(catalog, node) {
            self.with_view(|v| v.set_repo_shown(false));
            return;
        }
        let busy = self.wf.repo_busy.borrow().contains(&node.id);
        let age = self
            .wf
            .health
            .borrow()
            .get(&node.id)
            .map(|(_, at)| age_text(at.elapsed().as_secs() as i64));
        let panel = panel(
            checkable(catalog, node, self.wf.account.signed_in()),
            self.workflows_repo_seen(&node.id).as_ref(),
            age,
        );
        self.with_view(|v| {
            v.set_repo_shown(true);
            v.set_repo_busy(busy);
            v.set_repo_tone(panel.tone.into());
            v.set_repo_state(if busy {
                "Checking...".into()
            } else {
                panel.state.into()
            });
            v.set_repo_commit(panel.commit.into());
            v.set_repo_ci(panel.ci.into());
            v.set_repo_detail(panel.detail.into());
            v.set_repo_reason(panel.reason.into());
        });
        self.workflows_account_fill(node);
    }

    /// Refresh in the Repository section: ask GitHub about the selected node now.
    pub(in crate::workflows) fn workflows_repo_refresh(self: &Rc<Self>) {
        let id = self.workflows_selected();
        if !id.is_empty() {
            self.workflows_repo_ask(vec![id]);
        }
    }

    /// Opening a workflow (`all` false: nodes not asked yet) or the end of a run (`all`).
    /// Off screen nothing is asked; a run's wish is kept until Workflows is back.
    pub(in crate::workflows) fn workflows_repo_auto(self: &Rc<Self>, all: bool) {
        if !self.workflows_on_screen() {
            if all {
                self.wf.repo_later.set(true);
            }
            return;
        }
        let ids = match self.wf.open.borrow().as_ref() {
            Some(o) => due(
                &o.graph,
                senvakara_app::catalog(),
                self.wf.account.signed_in(),
                |id| self.wf.repos.borrow().contains_key(id),
                &self.wf.repo_busy.borrow(),
                all,
            ),
            None => return,
        };
        self.workflows_repo_ask(ids);
    }

    /// Workflows came back on screen after a run ended without it.
    pub(in crate::workflows) fn workflows_repo_flush(self: &Rc<Self>) {
        if self.wf.repo_later.get() && self.workflows_on_screen() {
            self.wf.repo_later.set(false);
            self.workflows_repo_auto(true);
        }
    }

    /// A run tab ended: ask again when it was a run of the open workflow.
    pub(in crate::workflows) fn workflows_repo_after_run(self: &Rc<Self>) {
        let open = self.wf.open.borrow().as_ref().map(|o| o.id.clone());
        let newest = self
            .backend
            .flow_history()
            .ok()
            .and_then(|runs| runs.into_iter().next())
            .and_then(|run| run.workflow_id);
        if open.is_some() && open == newest {
            self.workflows_repo_auto(true);
        }
    }

    /// Asks GitHub about each of `ids` that may be asked and is not being asked already,
    /// after writing the pending edits (the backend reads the saved workflow).
    pub(in crate::workflows) fn workflows_repo_ask(self: &Rc<Self>, ids: Vec<String>) {
        let catalog = senvakara_app::catalog();
        let Some((workflow, name, graph)) = self
            .wf
            .open
            .borrow()
            .as_ref()
            .map(|o| (o.id.clone(), o.name.clone(), o.graph.clone()))
        else {
            return;
        };
        let (signed_in, account) = (self.wf.account.signed_in(), self.wf.account.id());
        let asking: Vec<(String, Key)> = ids
            .into_iter()
            .filter_map(|id| {
                let node = graph
                    .node(&id)
                    .filter(|n| checkable(catalog, n, signed_in))?;
                let key = key_of(node, account.as_deref());
                self.wf
                    .repo_busy
                    .borrow_mut()
                    .insert(id.clone())
                    .then_some((id, key))
            })
            .collect();
        if asking.is_empty() {
            return;
        }
        self.wf.save_timer.stop();
        if let Err(error) = self
            .backend
            .workflow_save(Some(workflow.clone()), name, &graph)
        {
            let text = crate::inventory::friendly(&error);
            for (id, key) in asking {
                self.wf.repo_busy.borrow_mut().remove(&id);
                self.workflows_repo_store(&id, key, Err(text.clone()));
            }
            self.workflows_refresh(false);
            return;
        }
        self.workflows_fill_inspector(false);
        for (node, key) in asking {
            let backend = self.backend.clone();
            let (call_workflow, call_node) = (workflow.clone(), node.clone());
            let workflow = workflow.clone();
            self.run(
                async move { backend.workflow_repo_status(call_workflow, call_node).await },
                move |app, result| {
                    // The GitHub sentences are already complete: no host-oriented lead.
                    app.workflows_repo_answer(&workflow, &node, key, result.map_err(|e| e.message));
                },
            );
        }
    }

    /// A call came back. An answer for another workflow, a deleted node or settings edited
    /// meanwhile is dropped.
    fn workflows_repo_answer(
        self: &Rc<Self>,
        workflow: &str,
        node: &str,
        key: Key,
        result: Result<RepoStatus, String>,
    ) {
        let same = self
            .wf
            .open
            .borrow()
            .as_ref()
            .is_some_and(|o| o.id == workflow);
        if !same {
            return;
        }
        self.wf.repo_busy.borrow_mut().remove(node);
        let account = self.wf.account.id();
        let current = self
            .wf
            .open
            .borrow()
            .as_ref()
            .and_then(|o| o.graph.node(node).map(|n| key_of(n, account.as_deref())));
        if current.as_ref() == Some(&key) {
            self.workflows_repo_store(node, key, result);
        }
        self.workflows_refresh(false);
    }

    fn workflows_repo_store(&self, node: &str, key: Key, result: Result<RepoStatus, String>) {
        let (seen, health) = outcome(result);
        self.wf
            .repos
            .borrow_mut()
            .insert(node.to_string(), Entry { seen, key });
        self.wf
            .health
            .borrow_mut()
            .insert(node.to_string(), (health, Instant::now()));
        self.workflows_health_changed();
    }

    /// After an edit: forget what was asked for settings that are not the node's any more.
    pub(in crate::workflows) fn workflows_repo_forget_stale(&self) {
        if self.wf.repos.borrow().is_empty() {
            return;
        }
        let account = self.wf.account.id();
        let stale = match self.wf.open.borrow().as_ref() {
            Some(o) => stale_ids(&o.graph, &self.wf.repos.borrow(), account.as_deref()),
            None => return,
        };
        for id in stale {
            self.wf.repos.borrow_mut().remove(&id);
            self.wf.health.borrow_mut().remove(&id);
            self.workflows_health_changed();
        }
    }

    /// Another workflow was opened: nothing asked for the old one counts.
    pub(in crate::workflows) fn workflows_repo_clear(&self) {
        self.wf.repos.borrow_mut().clear();
        self.wf.repo_busy.borrow_mut().clear();
        self.wf.repo_later.set(false);
    }
}
