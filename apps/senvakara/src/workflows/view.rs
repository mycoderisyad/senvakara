//! What the canvas and palette show, built from the graph, the catalog and the inventory:
//! node cards with their honest state, connection curves and palette rows. Pure functions;
//! Slint only draws the result.

mod card;
mod edge;

pub use card::{last_run_state, node_row, target_of, title_of};
pub use edge::{edge_ends, edge_row};

use std::collections::{HashMap, HashSet};

use senvakara_app::workflow::Binding;
use senvakara_app::{Catalog, WorkflowProblem};

use crate::workflows::icons;
use crate::WfModule;

/// A machine as the inventory knows it: name, colour and whether it can be reached now.
#[derive(Debug, Clone, PartialEq)]
pub struct Machine {
    pub name: String,
    pub hue: i32,
    pub reachable: bool,
    /// "Connected" | "Not connected" | "Available" | "Offline" ...
    pub state: String,
}

/// Hosts by host id and devices by route id.
#[derive(Debug, Clone, Default)]
pub struct Machines {
    pub hosts: HashMap<String, Machine>,
    pub devices: HashMap<String, Machine>,
}

impl Machines {
    pub fn of(&self, binding: &Binding) -> Option<Machine> {
        match binding {
            Binding::Host { host_id } => self.hosts.get(host_id).cloned(),
            Binding::Device { route_id } => self.devices.get(route_id).cloned(),
            Binding::LocalPc => Some(Machine {
                name: "This PC".into(),
                hue: 0,
                reachable: true,
                state: "Ready".into(),
            }),
        }
    }
}

/// Problems by node id; the `""` key holds the workflow-wide ones.
pub fn problems_by_node(problems: &[WorkflowProblem]) -> HashMap<String, Vec<String>> {
    let mut out: HashMap<String, Vec<String>> = HashMap::new();
    for p in problems {
        out.entry(p.node.clone().unwrap_or_default())
            .or_default()
            .push(sentence(&p.message));
    }
    out
}

/// Validation speaks in lower case; the inspector shows sentences.
pub fn sentence(text: &str) -> String {
    let mut chars = text.chars();
    let mut out: String = match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => return String::new(),
    };
    if !out.ends_with(['.', '!', '?']) {
        out.push('.');
    }
    out
}

/// The categories folded when the app starts: all but the first, which holds the machines a
/// workflow begins with, so the whole palette is in view without scrolling.
pub fn folded_at_start(catalog: &Catalog) -> HashSet<String> {
    catalog
        .by_category()
        .keys()
        .skip(1)
        .map(|category| category.label().to_string())
        .collect()
}

/// Palette rows: one heading per category, then its modules, filtered by `query` (name,
/// summary or category, any case), in catalog category order. The modules of a category in
/// `folded` are marked as folded rather than left out, so folding keeps the row count and the
/// heading that was clicked. A search unfolds everything: a match is never hidden.
pub fn palette_rows(catalog: &Catalog, query: &str, folded: &HashSet<String>) -> Vec<WfModule> {
    let q = query.trim().to_lowercase();
    let mut rows = Vec::new();
    for (category, modules) in catalog.by_category() {
        let label = category.label();
        let hits: Vec<_> = modules
            .into_iter()
            .filter(|m| {
                q.is_empty()
                    || m.manifest.name.to_lowercase().contains(&q)
                    || m.manifest.summary.to_lowercase().contains(&q)
                    || label.to_lowercase().contains(&q)
            })
            .collect();
        if hits.is_empty() {
            continue;
        }
        let is_folded = q.is_empty() && folded.contains(label);
        rows.push(WfModule {
            id: Default::default(),
            name: label.into(),
            summary: Default::default(),
            header: true,
            folded: is_folded,
            count: hits.len() as i32,
            // node icons (WF-PROD-32)
            glyph: Default::default(),
        });
        rows.extend(hits.into_iter().map(|m| WfModule {
            id: m.manifest.id.clone().into(),
            name: m.manifest.name.clone().into(),
            summary: m.manifest.summary.clone().into(),
            header: false,
            folded: is_folded,
            count: 0,
            // node icons (WF-PROD-32)
            glyph: icons::image(icons::resolve(&m.manifest)),
        }));
    }
    rows
}

/// "100 %" for the zoom button.
pub fn zoom_text(zoom: f32) -> String {
    format!("{} %", (zoom * 100.0).round() as i32)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workflows::edit::add_node;
    use senvakara_app::Workflow;

    pub(super) fn setup() -> (Workflow, Catalog, Machines) {
        let catalog = Catalog::bundled().unwrap();
        let mut wf = Workflow::default();
        add_node(&mut wf, "host.ssh", 0.0, 0.0); // n1
        add_node(&mut wf, "automation.custom_script", 300.0, 0.0); // n2
        let mut machines = Machines::default();
        machines.hosts.insert(
            "h1".into(),
            Machine {
                name: "Fedora".into(),
                hue: 3,
                reachable: true,
                state: "Connected".into(),
            },
        );
        (wf, catalog, machines)
    }

    #[test]
    fn the_palette_groups_by_category_and_filters() {
        let catalog = Catalog::bundled().unwrap();
        let none = HashSet::new();
        let all = palette_rows(&catalog, "", &none);
        assert!(all[0].header && all[0].name == "Host");
        assert!(all.iter().any(|r| r.id == "automation.custom_script"));
        // Name, summary and category all count, in any case.
        let apk = palette_rows(&catalog, "APK", &none);
        let ids: Vec<&str> = apk
            .iter()
            .filter(|r| !r.header)
            .map(|r| r.id.as_str())
            .collect();
        assert_eq!(ids, ["deployment.flutter_deploy", "android.install_apk"]);
        let screen = palette_rows(&catalog, "SCREEN", &none);
        assert_eq!(screen.len(), 2);
        assert_eq!(
            (screen[0].name.as_str(), screen[1].id.as_str()),
            ("Android", "android.screenshot")
        );
        assert!(palette_rows(&catalog, "nothing like this", &none).is_empty());
    }

    #[test]
    fn a_folded_category_keeps_its_rows_but_marks_them_until_a_search() {
        let catalog = Catalog::bundled().unwrap();
        let all = palette_rows(&catalog, "", &HashSet::new());
        // Only the first category starts open.
        let folded = folded_at_start(&catalog);
        assert!(!folded.contains("Host") && folded.contains("Android"));
        let rows = palette_rows(&catalog, "", &folded);
        assert_eq!(rows.len(), all.len());
        let mut open = true;
        for row in &rows {
            if row.header {
                open = row.name == "Host";
            }
            assert_eq!(row.folded, !open, "{} {}", row.name, row.id);
        }
        // A heading counts its modules whether they are folded or not.
        let android = rows.iter().position(|r| r.header && r.name == "Android");
        let android = android.expect("an Android heading");
        let after = rows[android + 1..].iter().take_while(|r| !r.header).count();
        assert_eq!(rows[android].count as usize, after);
        // A search shows its matches even in a folded category.
        let screen = palette_rows(&catalog, "SCREEN", &folded);
        assert_eq!(screen.len(), 2);
        assert!(screen.iter().all(|r| !r.folded));
        assert_eq!(screen[0].count, 1);
    }

    #[test]
    fn messages_read_as_sentences() {
        assert_eq!(
            sentence("write the apply script"),
            "Write the apply script."
        );
        assert_eq!(sentence("Done."), "Done.");
        assert_eq!(sentence(""), "");
        assert_eq!(zoom_text(0.67), "67 %");
    }
}
