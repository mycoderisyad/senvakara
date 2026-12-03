//! Outputs and inputs in a run (WF-PROD-34): `SV_OUT` lines a step prints
//! on standard output are collected while it runs and stored in
//! `workflow_step_outputs` when it ends, masked first; a node's `inputs` are
//! read from them right before it runs and reach its scripts as
//! `SV_IN_<NAME>`.

use super::runner::{Failure, StepCtx};
use super::secrets::apply_masks;
use crate::logging;
use senvakara_storage::Db;
use senvakara_workflow::{input_source, CheckedNode, Collected, FailureKind, OutProblem};
use std::collections::BTreeMap;

/// Bytes a line may grow to before it is no longer an output.
const MAX_LINE: usize = 2048;
/// Earlier runs searched for an input.
const EARLIER_RUNS: usize = 50;

/// The standard output of one step, split into lines for `SV_OUT`.
#[derive(Debug, Default)]
pub(crate) struct Capture {
    partial: Vec<u8>,
    /// The line being read grew past [`MAX_LINE`]; skip to its end.
    skipping: bool,
    collected: Collected,
}

impl Capture {
    /// Takes a chunk of standard output.
    pub fn push(&mut self, bytes: &[u8]) {
        for &b in bytes {
            if b == b'\n' {
                self.end_line();
                continue;
            }
            if self.skipping {
                continue;
            }
            self.partial.push(b);
            if self.partial.len() > MAX_LINE {
                if self.partial.starts_with(b"SV_OUT ") {
                    self.collected.drop_one(OutProblem::TooLong);
                }
                self.partial.clear();
                self.skipping = true;
            }
        }
    }

    /// Ends the line being read, as at the end of a script.
    pub fn end_line(&mut self) {
        if !self.skipping && !self.partial.is_empty() {
            let line = String::from_utf8_lossy(&self.partial).into_owned();
            self.collected.take_line(&line);
        }
        self.partial.clear();
        self.skipping = false;
    }

    /// Takes one line that did not come from a script (a built-in node's
    /// own output).
    pub fn line(&mut self, line: &str) {
        self.end_line();
        self.collected.take_line(line);
    }

    /// What was collected so far; the capture starts over.
    pub fn take(&mut self) -> Collected {
        self.end_line();
        std::mem::take(&mut self.collected)
    }
}

/// `value` as stored and shown: every secret of the run masked, then cut to
/// the storage limit on a character boundary.
fn masked(value: &str, masks: &[String]) -> String {
    let mut out = apply_masks(value, masks);
    let mut cut = out.len().min(senvakara_workflow::MAX_OUTPUT_VALUE);
    while !out.is_char_boundary(cut) {
        cut -= 1;
    }
    out.truncate(cut);
    out
}

/// Stores what the step printed, masked, and says once what was dropped.
pub(crate) fn store(ctx: &StepCtx<'_>) {
    let collected = ctx.take_outputs();
    let title = ctx.title(ctx.node_id());
    if let Some(line) = collected.dropped_line() {
        ctx.log(format!("[{title}] {line}"));
    }
    if collected.values.is_empty() {
        return;
    }
    let masks = ctx.masks();
    let db = ctx.app.state.db.lock().unwrap();
    for (key, value) in &collected.values {
        let value = masked(value, &masks);
        if let Err(e) = db.put_step_output(&ctx.run_id, ctx.node_id(), key, &value) {
            logging::warn(&format!(
                "workflow run {}: output not kept: {e}",
                ctx.run_id
            ));
        }
    }
}

/// The value of `key` printed by `node` in `run_id`.
fn output_of(db: &Db, run_id: &str, node: &str, key: &str) -> Option<String> {
    let outputs = db.list_node_outputs(run_id, node).ok()?;
    outputs.into_iter().find(|o| o.key == key).map(|o| o.value)
}

/// The newest value of `key` printed by `node` in an earlier run of
/// `workflow_id` than `run_id`.
fn earlier_output(
    db: &Db,
    workflow_id: &str,
    run_id: &str,
    node: &str,
    key: &str,
) -> Option<String> {
    let runs = db.list_workflow_runs(workflow_id, EARLIER_RUNS).ok()?;
    runs.iter()
        .filter(|r| r.id != run_id)
        .find_map(|r| output_of(db, &r.id, node, key))
}

/// The values of `node`'s inputs by input name: from this run, and in a run
/// that does not cover the whole workflow also from the newest earlier run
/// that has them. A missing one fails the step as `Precondition`, before
/// anything is sent.
pub(crate) fn resolve_inputs(
    ctx: &StepCtx<'_>,
    node: &CheckedNode,
) -> Result<BTreeMap<String, String>, Failure> {
    let mut out = BTreeMap::new();
    if node.inputs.is_empty() {
        return Ok(out);
    }
    let db = ctx.app.state.db.lock().unwrap();
    for (name, source) in &node.inputs {
        let Some((from, key)) = input_source(source) else {
            return Err(Failure::new(
                FailureKind::Precondition,
                format!("the input {name} does not name a node and a value"),
            ));
        };
        let found = output_of(&db, &ctx.run_id, from, key).or_else(|| {
            ctx.reuse_outputs
                .then(|| earlier_output(&db, &ctx.workflow_id, &ctx.run_id, from, key))
                .flatten()
        });
        match found {
            Some(value) => {
                out.insert(name.clone(), value);
            }
            None => {
                let when = if ctx.reuse_outputs {
                    "in this run or an earlier one"
                } else {
                    "in this run"
                };
                return Err(Failure::new(
                    FailureKind::Precondition,
                    format!(
                        "the input {name} needs the value {key} from {}, which it did not print {when}",
                        ctx.title(from)
                    ),
                ));
            }
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn output_lines_are_found_across_chunks_and_overlong_lines_are_skipped() {
        let mut c = Capture::default();
        c.push(b"installing\nSV_OUT po");
        c.push(b"rt 80\r\nSV_OUT ");
        c.push(&vec![b'x'; MAX_LINE + 10]);
        c.push(b"\nSV_OUT url http://a/\nSV_OUT last 1");
        let got = c.take();
        assert_eq!(
            got.values,
            [
                ("port".to_string(), "80".to_string()),
                ("url".to_string(), "http://a/".to_string()),
                ("last".to_string(), "1".to_string()),
            ]
        );
        assert_eq!(got.dropped, 1);
        assert!(c.take().values.is_empty());
    }

    #[test]
    fn a_value_holding_a_secret_is_masked_before_it_is_kept() {
        let masks = crate::wfrun::secrets::mask_parts("hunter2-secret");
        assert_eq!(masked("hunter2-secret", &masks), "[secret]");
        assert_eq!(masked("pw=hunter2-secret;", &masks), "pw=[secret];");
        let wide = "é".repeat(600);
        assert!(masked(&wide, &[]).len() <= senvakara_workflow::MAX_OUTPUT_VALUE);
    }
}
