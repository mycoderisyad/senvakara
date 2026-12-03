//! Ready-made workflows the user adds from the toolbar or the gallery
//! (ADR-040). Each template is a data file in `templates/*.toml`, embedded at
//! build time (see `build.rs`) and read through this registry. A template only
//! adds nodes and connections; settings it cannot know (user name, key) stay
//! empty, so the canvas asks for them, and it grants no permission: the user
//! turns those on in the workflow settings (SECURITY §6).

mod file;

use crate::graph::{Edge, EdgeKind, Node, When, Workflow};
use crate::layout::auto_layout;
use crate::module::BindKind;
use crate::Catalog;
use file::Template;
use std::collections::BTreeSet;
use std::fmt;
use std::sync::OnceLock;

/// "New VPS baseline", in run order (plan WF §7). The `vps_baseline`
/// template lists the same modules; a test keeps the two equal.
pub const VPS_BASELINE: [&str; 6] = [
    "security.system_update",
    "security.sudo_user",
    "security.ssh_hardening",
    "networking.firewall",
    "security.fail2ban",
    "security.unattended_upgrades",
];

/// Card size the canvas draws nodes at, for the auto layout of templates
/// that give no positions (the canvas owns the real numbers).
const CARD_W: f32 = 220.0;
const CARD_H: f32 = 84.0;

/// What the gallery shows about a template.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TemplateInfo {
    pub id: String,
    pub name: String,
    pub summary: String,
    pub category: String,
    /// Nodes it adds, machine placeholders included.
    pub nodes: usize,
}

/// Why a template could not be added.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TemplateError {
    /// No bundled template has this id.
    Unknown(String),
    /// The node to join is not on the canvas or is the wrong kind; the text
    /// is the kind of machine, such as "an SSH host".
    ChooseAnchor(&'static str),
    /// A node was named but the template does not have exactly one machine.
    OwnMachines,
    /// The bundled file is broken; the text names the file and the reason.
    Broken(String),
}

impl fmt::Display for TemplateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unknown(id) => write!(f, "there is no template called {id}"),
            Self::ChooseAnchor(kind) => write!(f, "choose {kind} node for this template"),
            Self::OwnMachines => f.write_str(
                "this template sets up more than one machine, so it cannot join one that is already on the canvas",
            ),
            Self::Broken(reason) => write!(f, "the template is broken ({reason})"),
        }
    }
}

impl std::error::Error for TemplateError {}

/// Every bundled template, in file name order. A file that fails its checks
/// is left out; the bundled-templates test keeps that from shipping.
pub fn templates(catalog: &Catalog) -> Vec<TemplateInfo> {
    file::bundled()
        .iter()
        .filter_map(|(name, text)| file::parse(name, text, catalog).ok())
        .map(|t| TemplateInfo {
            nodes: t.nodes.len(),
            id: t.id,
            name: t.name,
            summary: t.summary,
            category: t.category,
        })
        .collect()
}

fn find(id: &str, catalog: &Catalog) -> Result<Template, TemplateError> {
    let (name, text) = file::bundled()
        .iter()
        .find(|(name, _)| name.strip_suffix(".toml") == Some(id))
        .ok_or_else(|| TemplateError::Unknown(id.to_string()))?;
    file::parse(name, text, catalog).map_err(TemplateError::Broken)
}

fn fresh_id(used: &mut BTreeSet<String>) -> String {
    let id = (1..)
        .map(|i| format!("n{i}"))
        .find(|id| !used.contains(id))
        .expect("an unused id");
    used.insert(id.clone());
    id
}

/// Positions of the template's nodes relative to its own origin, in node
/// order: the file's, or the auto layout's when the file gives none.
fn positions(t: &Template, catalog: &Catalog) -> Vec<(f32, f32)> {
    if let Some(given) = t
        .nodes
        .iter()
        .map(|n| n.x.zip(n.y))
        .collect::<Option<Vec<_>>>()
    {
        return given;
    }
    let mut sketch = Workflow::default();
    for def in &t.nodes {
        sketch.nodes.push(Node {
            id: def.key.clone(),
            module: def.module.clone(),
            ..Node::default()
        });
        if let Some(on) = &def.on {
            sketch
                .edges
                .push(edge(&def.key, on, EdgeKind::Target, None));
        }
    }
    for e in &t.edges {
        sketch
            .edges
            .push(edge(&e.from, &e.to, e.kind, Some(e.when)));
    }
    auto_layout(&sketch, catalog, CARD_W, CARD_H)
        .into_iter()
        .map(|p| (p.x, p.y))
        .collect()
}

fn edge(from: &str, to: &str, kind: EdgeKind, when: Option<When>) -> Edge {
    Edge {
        from: from.to_string(),
        to: to.to_string(),
        kind,
        when: when.unwrap_or_default(),
    }
}

/// Adds the nodes and connections of template `id` to `wf`, with fresh safe
/// ids, and returns the new ids in the template's node order (a new machine
/// placeholder first). Nothing already in `wf` is touched.
///
/// With `anchor` the template joins that node instead of adding its own
/// machine placeholder, and its steps are laid out relative to it; the node
/// must be of the placeholder's module and the template must have exactly one
/// machine. Without it the template's top left corner goes to `origin`.
///
/// # Errors
///
/// [`TemplateError`] for an unknown id, an unusable `anchor` or a broken
/// bundled file. `wf` is unchanged then.
pub fn instantiate(
    id: &str,
    wf: &mut Workflow,
    catalog: &Catalog,
    anchor: Option<&str>,
    origin: (f32, f32),
) -> Result<Vec<String>, TemplateError> {
    let t = find(id, catalog)?;
    let rel = positions(&t, catalog);
    let reuse = match anchor {
        None => None,
        Some(want) => {
            let [only] = t.anchors(catalog)[..] else {
                return Err(TemplateError::OwnMachines);
            };
            let module = &t.nodes[only].module;
            let existing = wf
                .node(want)
                .filter(|n| &n.module == module)
                .ok_or_else(|| {
                    let kind = catalog.get(module).and_then(|m| m.manifest.binds);
                    TemplateError::ChooseAnchor(kind.map_or("a machine", BindKind::label))
                })?;
            Some((only, existing.id.clone(), existing.x, existing.y))
        }
    };
    let (ox, oy) = match &reuse {
        Some((i, _, x, y)) => (x - rel[*i].0, y - rel[*i].1),
        None => origin,
    };

    let mut used: BTreeSet<String> = wf.nodes.iter().map(|n| n.id.clone()).collect();
    let mut ids = Vec::with_capacity(t.nodes.len());
    let mut nodes = Vec::new();
    let mut added = Vec::new();
    for (i, def) in t.nodes.iter().enumerate() {
        if let Some((_, existing, _, _)) = reuse.as_ref().filter(|(only, ..)| *only == i) {
            ids.push(existing.clone());
            continue;
        }
        let new_id = fresh_id(&mut used);
        nodes.push(Node {
            id: new_id.clone(),
            module: def.module.clone(),
            title: def.title.clone(),
            x: (ox + rel[i].0).round(),
            y: (oy + rel[i].1).round(),
            params: def.params.clone(),
            ..Node::default()
        });
        added.push(new_id.clone());
        ids.push(new_id);
    }

    let index = |key: &str| t.nodes.iter().position(|n| n.key == key);
    let mut edges = Vec::new();
    for (i, def) in t.nodes.iter().enumerate() {
        if let Some(machine) = def.on.as_deref().and_then(index) {
            edges.push(edge(&ids[i], &ids[machine], EdgeKind::Target, None));
        }
        for e in t.edges.iter().filter(|e| e.to == def.key) {
            let Some(from) = index(&e.from) else { continue };
            edges.push(edge(&ids[from], &ids[i], e.kind, Some(e.when)));
        }
    }
    wf.nodes.extend(nodes);
    wf.edges.extend(edges);
    Ok(added)
}

/// Adds the baseline steps, each running after the one before and all on
/// `host` (an SSH host node already on the canvas), or on a new SSH host
/// node at (`x`, `y`) when `host` is `None`. Returns the added ids, the new
/// host first. A wrapper over the `vps_baseline` template.
///
/// Fails when `host` is not an SSH host node of `wf`.
pub fn add_vps_baseline(
    wf: &mut Workflow,
    host: Option<&str>,
    x: f32,
    y: f32,
) -> Result<Vec<String>, String> {
    // The bundled catalog is parsed once; `the_bundled_catalog_loads` keeps it valid.
    static CATALOG: OnceLock<Result<Catalog, String>> = OnceLock::new();
    let catalog = CATALOG
        .get_or_init(Catalog::bundled)
        .as_ref()
        .map_err(Clone::clone)?;
    instantiate("vps_baseline", wf, catalog, host, (x, y)).map_err(|e| match e {
        TemplateError::ChooseAnchor(_) => "choose an SSH host node for the baseline".to_string(),
        other => other.to_string(),
    })
}

#[cfg(test)]
mod tests;
