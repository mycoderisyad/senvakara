//! The Script section of a node (ADR-035, WF-PROD-27): which file of each script runs on the
//! node's host (the base file or its `.apt.sh` / `.dnf.sh` variant) and whether it is the bundled
//! text or the user's edit, with the backend's warning when an edit is passed over there. The
//! choice is the backend's own [`resolve_script`] (what `workflow_node_scripts` returns), made on
//! the open graph so an edit shows at once, with the package manager from the host's cached
//! facts. The editor opens the file that runs, and an edit is stored under that file's name.

use std::rc::Rc;

use senvakara_app::workflow::{
    resolve_script, Executor, Node, PackageManager, ResolvedScript, ScriptSource, Variant,
    SCRIPT_FILES,
};
use senvakara_app::Catalog;
use slint::{ModelRc, SharedString, VecModel};

use super::edit;
use super::states::state_host;
use crate::App;

/// Base script files the inspector offers for a node.
pub fn script_files(catalog: &Catalog, node: &Node) -> Vec<&'static str> {
    let Some(m) = catalog.get(&node.module) else {
        return Vec::new();
    };
    if m.manifest.executor != Executor::SshScript {
        return Vec::new();
    }
    if m.manifest.user_scripts {
        return vec!["apply.sh", "check.sh"];
    }
    SCRIPT_FILES
        .into_iter()
        .filter(|f| m.files.contains_key(*f))
        .collect()
}

/// One script as the section shows it: the file that runs on the host and where it comes from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shown {
    /// The file the editor opens and an edit is stored under.
    pub file: String,
    pub variant: Variant,
    pub source: ScriptSource,
    pub text: String,
    pub warning: Option<String>,
}

/// The scripts of `node` for a host with `pkg` (`None`: no host or not probed), in the order of
/// `files`. A base file nothing provides yet (a custom script not written) is offered empty.
pub fn shown_scripts(
    catalog: &Catalog,
    node: &Node,
    files: &[&'static str],
    pkg: Option<PackageManager>,
) -> Vec<Shown> {
    let module = catalog.get(&node.module);
    files
        .iter()
        .map(|base| {
            let resolved: Option<ResolvedScript> =
                module.and_then(|m| resolve_script(m, &node.scripts, base, pkg));
            match resolved {
                Some(r) => Shown {
                    file: r.file,
                    variant: r.variant,
                    source: r.source,
                    text: r.text,
                    warning: r.warning,
                },
                None => Shown {
                    file: base.to_string(),
                    variant: Variant::Base,
                    source: ScriptSource::Override,
                    text: String::new(),
                    warning: None,
                },
            }
        })
        .collect()
}

/// The word for a variant: the base file is common to every system.
pub fn variant_word(variant: Variant) -> &'static str {
    match variant {
        Variant::Base => "Common",
        Variant::Apt => "apt",
        Variant::Dnf => "dnf",
    }
}

/// "apply.dnf.sh · dnf · Bundled": the file, its variant and its source.
pub fn script_line(file: &str, variant: Variant, source: ScriptSource) -> String {
    let source = match source {
        ScriptSource::Bundled => "Bundled",
        ScriptSource::Override => "Your edit",
    };
    format!("{file} · {} · {source}", variant_word(variant))
}

/// What the section says about the host, above the lines.
pub fn host_note(has_host: bool, pkg: Option<PackageManager>) -> String {
    match (has_host, pkg) {
        (false, _) => "This node has no host yet: the host decides which variant runs. These are the common files.".into(),
        (true, None) => "The host's system is not known yet (Refresh on the host node reads it): these are the common files.".into(),
        (true, Some(pkg)) => format!("For this node's host, which installs with {}.", pkg.as_str()),
    }
}

impl App {
    /// The scripts the selected node shows, with its host and the host's package manager.
    fn workflows_scripts_of(&self, id: &str) -> Option<(Vec<Shown>, bool, Option<PackageManager>)> {
        let open = self.wf.open.borrow();
        let o = open.as_ref()?;
        let node = o.graph.node(id)?;
        let catalog = senvakara_app::catalog();
        let host = state_host(&o.graph, node);
        let pkg = self.workflows_pkg_of(host.as_deref());
        let files = script_files(catalog, node);
        Some((
            shown_scripts(catalog, node, &files, pkg),
            host.is_some(),
            pkg,
        ))
    }

    /// Fills the Script section: the files that run, the lines saying where each comes from,
    /// and the shown file's text.
    pub(super) fn workflows_fill_script(&self, node: &Node) {
        let Some((shown, has_host, pkg)) = self.workflows_scripts_of(&node.id) else {
            return;
        };
        let user = senvakara_app::catalog()
            .get(&node.module)
            .is_some_and(|m| m.manifest.user_scripts);
        let index = self.wf.script.get().min(shown.len().saturating_sub(1));
        let (text, custom) = shown.get(index).map_or((String::new(), false), |s| {
            (s.text.clone(), s.source == ScriptSource::Override && !user)
        });
        let names: Vec<SharedString> = shown.iter().map(|s| s.file.as_str().into()).collect();
        let lines: Vec<SharedString> = shown
            .iter()
            .map(|s| script_line(&s.file, s.variant, s.source).into())
            .collect();
        let warnings: Vec<SharedString> = shown
            .iter()
            .filter_map(|s| s.warning.as_deref().map(SharedString::from))
            .collect();
        let note = host_note(has_host, pkg);
        self.with_view(|v| {
            v.set_scripts(ModelRc::new(VecModel::from(names)));
            v.set_script_index(index as i32);
            v.set_script_text(text.into());
            v.set_script_custom(custom);
            v.set_script_lines(ModelRc::new(VecModel::from(lines)));
            v.set_script_warnings(ModelRc::new(VecModel::from(warnings)));
            v.set_script_note(note.into());
        });
    }

    pub(super) fn workflows_pick_script(self: &Rc<Self>, index: i32) {
        self.wf.script.set(index.max(0) as usize);
        self.workflows_fill_inspector(true);
    }

    /// The file the editor shows for node `id`: the one that runs on its host.
    fn shown_script(&self, id: &str) -> Option<String> {
        let (shown, _, _) = self.workflows_scripts_of(id)?;
        shown.get(self.wf.script.get()).map(|s| s.file.clone())
    }

    pub(super) fn workflows_script_edited(self: &Rc<Self>, text: &str) {
        let id = self.workflows_selected();
        let Some(file) = self.shown_script(&id) else {
            return;
        };
        self.workflows_edit_as(Some(&format!("script:{id}:{file}")), |wf| {
            edit::set_script(wf, senvakara_app::catalog(), &id, &file, text)
        });
        let custom = {
            let open = self.wf.open.borrow();
            open.as_ref()
                .and_then(|o| o.graph.node(&id))
                .is_some_and(|n| {
                    n.scripts.contains_key(&file)
                        && senvakara_app::catalog()
                            .get(&n.module)
                            .is_some_and(|m| !m.manifest.user_scripts)
                })
        };
        self.with_view(|v| v.set_script_custom(custom));
        self.workflows_refresh(false);
        // "Bundled" turns into "Your edit" (or back) as it is typed.
        if let Some(node) = self
            .wf
            .open
            .borrow()
            .as_ref()
            .and_then(|o| o.graph.node(&id).cloned())
        {
            self.workflows_fill_script_lines(&node);
        }
    }

    /// Only the lines and warnings, so the editor keeps its cursor while typing.
    fn workflows_fill_script_lines(&self, node: &Node) {
        let Some((shown, _, _)) = self.workflows_scripts_of(&node.id) else {
            return;
        };
        let lines: Vec<SharedString> = shown
            .iter()
            .map(|s| script_line(&s.file, s.variant, s.source).into())
            .collect();
        let warnings: Vec<SharedString> = shown
            .iter()
            .filter_map(|s| s.warning.as_deref().map(SharedString::from))
            .collect();
        self.with_view(|v| {
            v.set_script_lines(ModelRc::new(VecModel::from(lines)));
            v.set_script_warnings(ModelRc::new(VecModel::from(warnings)));
        });
    }

    pub(super) fn workflows_script_reset(self: &Rc<Self>) {
        let id = self.workflows_selected();
        let Some(file) = self.shown_script(&id) else {
            return;
        };
        self.workflows_edit(|wf| {
            if let Some(n) = wf.nodes.iter_mut().find(|n| n.id == id) {
                n.scripts.remove(&file);
            }
        });
        self.workflows_refresh(true);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workflows::edit::add_node;
    use senvakara_app::Workflow;

    #[test]
    fn each_script_line_names_the_file_its_variant_and_its_source() {
        assert_eq!(
            script_line("apply.sh", Variant::Base, ScriptSource::Bundled),
            "apply.sh · Common · Bundled"
        );
        assert_eq!(
            script_line("apply.dnf.sh", Variant::Dnf, ScriptSource::Override),
            "apply.dnf.sh · dnf · Your edit"
        );
        assert_eq!(
            script_line("check.apt.sh", Variant::Apt, ScriptSource::Bundled),
            "check.apt.sh · apt · Bundled"
        );
        assert!(host_note(false, None).contains("the host decides which variant runs"));
        assert!(host_note(true, Some(PackageManager::Dnf)).ends_with("installs with dnf."));
    }

    #[test]
    fn a_node_without_variants_shows_its_base_files_and_its_own_edit() {
        let catalog = Catalog::bundled().unwrap();
        let mut wf = Workflow::default();
        let id = add_node(&mut wf, "database.redis", 0.0, 0.0);
        let files = script_files(&catalog, wf.node(&id).unwrap());
        assert!(files.contains(&"apply.sh"));
        let shown = shown_scripts(
            &catalog,
            wf.node(&id).unwrap(),
            &files,
            Some(PackageManager::Dnf),
        );
        // The files come in the module's own order; find the one under test.
        let apply = shown.iter().find(|s| s.file == "apply.sh").unwrap();
        assert_eq!(
            (apply.variant, apply.source),
            (Variant::Base, ScriptSource::Bundled)
        );
        wf.nodes[0]
            .scripts
            .insert("apply.sh".into(), "echo mine".into());
        let shown = shown_scripts(&catalog, wf.node(&id).unwrap(), &files, None);
        let apply = shown.iter().find(|s| s.file == "apply.sh").unwrap();
        assert_eq!(
            (apply.source, apply.text.as_str()),
            (ScriptSource::Override, "echo mine")
        );
    }

    #[test]
    fn a_custom_script_is_offered_under_its_base_name_on_any_host() {
        let catalog = Catalog::bundled().unwrap();
        let mut wf = Workflow::default();
        let id = add_node(&mut wf, "automation.custom_script", 0.0, 0.0);
        let node = wf.node(&id).unwrap();
        let files = script_files(&catalog, node);
        assert_eq!(files, ["apply.sh", "check.sh"]);
        let shown = shown_scripts(&catalog, node, &files, Some(PackageManager::Apt));
        assert_eq!(shown[0].file, "apply.sh");
        assert_eq!(shown[1].file, "check.sh");
    }
}
