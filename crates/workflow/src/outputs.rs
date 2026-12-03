//! Outputs and inputs between nodes (WF-PROD-34). A step prints
//! `SV_OUT <key> <value>` on its standard output; the app keeps each value
//! for the run, and a later node that names it in its `inputs` gets it as
//! `SV_IN_<NAME>`, exported like a setting. An output is never a secret:
//! scripts must not print one, and the app masks a value that holds one.

use crate::params::{exports, ParamValue};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Outputs one node keeps per run.
pub const MAX_OUTPUTS: usize = 32;
/// Longest output key.
pub const MAX_OUTPUT_KEY: usize = 32;
/// Longest output value in bytes.
pub const MAX_OUTPUT_VALUE: usize = 1024;
/// Output declarations one manifest may carry.
const MAX_DECLARED: usize = 32;
/// Longest summary of a declared output.
const MAX_SUMMARY: usize = 200;

/// The line marker a script prints an output with.
pub const OUT_MARK: &str = "SV_OUT ";

/// Whether `key` may name an output: a lowercase letter, then up to 31
/// lowercase letters, digits or `_`.
pub fn valid_output_key(key: &str) -> bool {
    let mut bytes = key.bytes();
    bytes.next().is_some_and(|b| b.is_ascii_lowercase())
        && key.len() <= MAX_OUTPUT_KEY
        && bytes.all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

/// An output a manifest says its scripts print, so the canvas can offer it
/// as an input before any run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OutputDecl {
    pub name: String,
    pub summary: String,
}

/// Checks the `[[outputs]]` of module `id`.
pub(crate) fn check_decls(id: &str, decls: &[OutputDecl]) -> Result<(), String> {
    if decls.len() > MAX_DECLARED {
        return Err(format!(
            "module {id}: at most {MAX_DECLARED} outputs are declared"
        ));
    }
    let mut seen = std::collections::BTreeSet::new();
    for d in decls {
        if !valid_output_key(&d.name) || !seen.insert(d.name.as_str()) {
            return Err(format!("module {id}: bad or repeated output `{}`", d.name));
        }
        let summary = d.summary.trim();
        if summary.is_empty() || summary.len() > MAX_SUMMARY || summary.contains(char::is_control) {
            return Err(format!(
                "module {id}: output `{}` needs a one-line summary",
                d.name
            ));
        }
    }
    Ok(())
}

/// Why an `SV_OUT` line was not kept.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutProblem {
    BadKey,
    TooLong,
    Control,
    TooMany,
}

impl OutProblem {
    /// A sentence fragment for the run log.
    pub fn text(self) -> &'static str {
        match self {
            Self::BadKey => "the key is not a lowercase name of up to 32 characters",
            Self::TooLong => "the value is longer than 1024 bytes",
            Self::Control => "the value holds a control character",
            Self::TooMany => "the node already printed 32 outputs",
        }
    }
}

/// One line of a script's standard output read as an output: `None` when it
/// is not an `SV_OUT` line, the key and value when it is a good one.
pub fn parse_out_line(line: &str) -> Option<Result<(String, String), OutProblem>> {
    let line = line.strip_suffix('\n').unwrap_or(line);
    let line = line.strip_suffix('\r').unwrap_or(line);
    let rest = line.strip_prefix(OUT_MARK)?;
    let (key, value) = rest.split_once(' ').unwrap_or((rest, ""));
    if !valid_output_key(key) {
        return Some(Err(OutProblem::BadKey));
    }
    if value.len() > MAX_OUTPUT_VALUE {
        return Some(Err(OutProblem::TooLong));
    }
    if value.contains(char::is_control) {
        return Some(Err(OutProblem::Control));
    }
    Some(Ok((key.to_string(), value.to_string())))
}

/// The outputs one step printed, in the order first seen; a key printed
/// again keeps its latest value.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Collected {
    pub values: Vec<(String, String)>,
    /// `SV_OUT` lines that were not kept.
    pub dropped: usize,
    /// Why the first of them was not kept.
    pub first_problem: Option<OutProblem>,
}

impl Collected {
    /// Takes one whole line of standard output; other lines are ignored.
    pub fn take_line(&mut self, line: &str) {
        match parse_out_line(line) {
            None => {}
            Some(Ok((key, value))) => {
                if let Some(slot) = self.values.iter_mut().find(|(k, _)| *k == key) {
                    slot.1 = value;
                } else if self.values.len() < MAX_OUTPUTS {
                    self.values.push((key, value));
                } else {
                    self.drop_one(OutProblem::TooMany);
                }
            }
            Some(Err(problem)) => self.drop_one(problem),
        }
    }

    /// Counts a line that was cut off or otherwise not kept.
    pub fn drop_one(&mut self, problem: OutProblem) {
        self.dropped += 1;
        self.first_problem.get_or_insert(problem);
    }

    /// The one log line about dropped outputs, if any were dropped.
    pub fn dropped_line(&self) -> Option<String> {
        let problem = self.first_problem?;
        Some(match self.dropped {
            1 => format!("1 SV_OUT line was not kept: {}", problem.text()),
            n => format!(
                "{n} SV_OUT lines were not kept; the first because {}",
                problem.text()
            ),
        })
    }
}

/// The node and key an input reads, from `<node id>.<key>`.
pub fn input_source(source: &str) -> Option<(&str, &str)> {
    source
        .split_once('.')
        .filter(|(node, key)| !node.is_empty() && valid_output_key(key))
}

/// One `export SV_IN_<NAME>=<word>` line per input value, quoted like a
/// setting.
pub fn input_exports(values: &BTreeMap<String, String>) -> Result<String, String> {
    let values: BTreeMap<String, ParamValue> = values
        .iter()
        .map(|(name, value)| (name.clone(), ParamValue::Text(value.clone())))
        .collect();
    exports("SV_IN_", &values, &BTreeMap::new())
}

#[cfg(test)]
mod tests;
