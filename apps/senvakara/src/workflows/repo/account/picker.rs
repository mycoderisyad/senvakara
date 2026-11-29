//! The repository list of the signed-in GitHub account and what choosing one does to the
//! node: its repository, and its default branch while the branch was left as it was.

use std::rc::Rc;

use senvakara_app::{CmdResult, GithubRepoChoice};
use serde_json::json;
use slint::SharedString;

use crate::workflows::edit::set_param;
use crate::App;

use super::super::is_repo;
use super::{branch_after_pick, choice_names, chosen, Picker};

impl App {
    /// Choose repository: ask GitHub, once per press, which repositories the App can see.
    pub(super) fn workflows_account_list(self: &Rc<Self>) {
        let state = &self.wf.account;
        let Some(account) = state.id() else { return };
        if *state.picker.borrow() == Picker::Loading {
            return;
        }
        *state.picker.borrow_mut() = Picker::Loading;
        state.choices.set_vec(Vec::new());
        self.workflows_account_show();
        let backend = self.backend.clone();
        self.run(
            async move { backend.github_repositories().await },
            move |app, result| app.workflows_account_listed(&account, result),
        );
    }

    /// The list arrived. It is dropped when the account changed meanwhile.
    fn workflows_account_listed(&self, account: &str, result: CmdResult<Vec<GithubRepoChoice>>) {
        let state = &self.wf.account;
        if state.id().as_deref() != Some(account) {
            return;
        }
        let picker = match result {
            Ok(choices) => Picker::Ready(choices),
            Err(error) => Picker::Failed(error.message),
        };
        if let Picker::Ready(choices) = &picker {
            state.choices.set_vec(
                choice_names(choices)
                    .into_iter()
                    .map(SharedString::from)
                    .collect::<Vec<_>>(),
            );
        }
        *state.picker.borrow_mut() = picker;
        self.workflows_account_show();
    }

    /// An entry of the picker was chosen: the node gets that repository, and its default
    /// branch while the node's branch was not changed from the module's own default.
    pub(super) fn workflows_account_pick(self: &Rc<Self>, index: i32) {
        let picked = match &*self.wf.account.picker.borrow() {
            Picker::Ready(choices) => chosen(choices, usize::try_from(index).unwrap_or(0)).cloned(),
            _ => None,
        };
        let Some(choice) = picked else { return };
        let catalog = senvakara_app::catalog();
        let selected = self.wf.selected.borrow().clone();
        let node = self
            .wf
            .open
            .borrow()
            .as_ref()
            .and_then(|o| o.graph.node(&selected).cloned())
            .filter(|node| is_repo(catalog, node));
        let Some(node) = node else { return };
        let module_default = catalog
            .get(&node.module)
            .and_then(|module| module.param("branch"))
            .and_then(|param| param.default.as_ref())
            .and_then(|value| value.as_str())
            .unwrap_or_default();
        let current = node
            .params
            .get("branch")
            .and_then(|value| value.as_str())
            .unwrap_or_default();
        let branch = branch_after_pick(current, module_default, &choice.default_branch);
        self.workflows_edit(|wf| {
            set_param(wf, &node.id, "repo", json!(choice.full_name));
            if let Some(branch) = &branch {
                set_param(wf, &node.id, "branch", json!(branch));
            }
        });
        self.workflows_refresh(true);
    }
}
