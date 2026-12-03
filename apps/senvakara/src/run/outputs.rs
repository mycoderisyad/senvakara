//! What each step of a run printed for later steps (WF-PROD-34), shown under the step in the run
//! tab. The backend stored the values when the steps ended, masked; they are read once when a run
//! ends and when a past run is opened, never polled. A value is cut for display; the full value
//! stays in the history and reaches later nodes unchanged.

use senvakara_app::StepOutputView;
use slint::{Model, ModelRc, VecModel};

use super::RunPane;
use crate::RunOutput;

/// Characters of one value shown in the tab.
const SHOWN_CHARS: usize = 200;

/// `value` as the tab shows it: cut with "..." when it is long.
pub fn shown_value(value: &str) -> String {
    if value.chars().count() <= SHOWN_CHARS {
        return value.to_string();
    }
    let cut: String = value.chars().take(SHOWN_CHARS).collect();
    format!("{cut}...")
}

/// For each step, in order, the (key, shown value) pairs its node printed in the run. `nodes`
/// names the node of each step.
pub(super) fn by_step(outputs: &[StepOutputView], nodes: &[String]) -> Vec<Vec<(String, String)>> {
    nodes
        .iter()
        .map(|node| {
            outputs
                .iter()
                .filter(|o| !node.is_empty() && o.node_id == *node)
                .map(|o| (o.key.clone(), shown_value(&o.value)))
                .collect()
        })
        .collect()
}

impl RunPane {
    /// Reads the outputs of this run and shows them under their steps. A run without an id yet,
    /// or one the history cannot answer for, shows none.
    pub(super) fn load_outputs(&self) {
        let Some(run_id) = self.run_id() else { return };
        let Ok(outputs) = self.backend.workflow_run_outputs(&run_id) else {
            return;
        };
        for (index, pairs) in by_step(&outputs, &self.nodes).into_iter().enumerate() {
            let Some(mut step) = self.steps.row_data(index) else {
                continue;
            };
            let rows: Vec<RunOutput> = pairs
                .into_iter()
                .map(|(key, value)| RunOutput {
                    key: key.into(),
                    value: value.into(),
                })
                .collect();
            step.outputs = ModelRc::new(VecModel::from(rows));
            self.steps.set_row_data(index, step);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn out(node: &str, key: &str, value: &str) -> StepOutputView {
        StepOutputView {
            node_id: node.into(),
            key: key.into(),
            value: value.into(),
        }
    }

    #[test]
    fn each_step_gets_the_outputs_of_its_own_node_in_order() {
        let outputs = [
            out("n2", "version", "1.4.2"),
            out("n3", "path", "/srv/app.tar.gz"),
            out("n2", "address", "10.0.0.5"),
        ];
        let nodes = ["n2".to_string(), "n3".to_string(), "n9".to_string()];
        let got = by_step(&outputs, &nodes);
        assert_eq!(
            got[0],
            [
                ("version".to_string(), "1.4.2".to_string()),
                ("address".to_string(), "10.0.0.5".to_string())
            ]
        );
        assert_eq!(got[1].len(), 1);
        assert!(got[2].is_empty());
    }

    #[test]
    fn a_step_without_a_node_gets_nothing() {
        let outputs = [out("", "key", "value")];
        assert!(by_step(&outputs, &[String::new()])[0].is_empty());
    }

    #[test]
    fn a_long_value_is_cut_for_display_and_a_short_one_is_not() {
        assert_eq!(shown_value("1.4.2"), "1.4.2");
        let long = "x".repeat(300);
        let shown = shown_value(&long);
        assert_eq!(shown.chars().count(), SHOWN_CHARS + 3);
        assert!(shown.ends_with("..."));
        let exact = "y".repeat(SHOWN_CHARS);
        assert_eq!(shown_value(&exact), exact);
    }
}
