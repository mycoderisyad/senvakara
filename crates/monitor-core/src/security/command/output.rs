//! The combined output split back into its parts.

use super::{SecurityPart, Unavailable, UpdateTool};
use crate::security::text::plain_text;
use crate::security::MAX_FIELD_BYTES;

/// One part of the combined output.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PartResult {
    pub part: SecurityPart,
    /// For [`SecurityPart::Updates`], the package manager that ran.
    pub tool: Option<UpdateTool>,
    /// The part's standard output, or why there is none.
    pub outcome: Result<Vec<u8>, Unavailable>,
}

impl PartResult {
    /// The output as text, invalid UTF-8 as U+FFFD.
    pub fn text(&self) -> Option<String> {
        self.outcome
            .as_ref()
            .ok()
            .map(|bytes| String::from_utf8_lossy(bytes).into_owned())
    }
}

/// Every part of one combined read, in [`SecurityPart::ALL`] order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CombinedOutput {
    pub parts: Vec<PartResult>,
}

impl CombinedOutput {
    pub fn get(&self, part: SecurityPart) -> Option<&PartResult> {
        self.parts.iter().find(|p| p.part == part)
    }
}

/// Splits the output of [`super::SecurityReadPlan::command`] into its
/// parts. A part with no BEGIN line is [`Unavailable::Missing`], one with
/// no END line [`Unavailable::Incomplete`]. Lines that are not separators
/// of this `nonce` are part data, never structure.
pub fn split_combined_output(output: &[u8], nonce: &str) -> CombinedOutput {
    let marker = format!("@@SV-SEC-{nonce} ");
    let mut results: Vec<PartResult> = SecurityPart::ALL
        .into_iter()
        .map(|part| PartResult {
            part,
            tool: None,
            outcome: Err(Unavailable::Missing),
        })
        .collect();
    let mut open: Option<Open> = None;
    for line in output.split(|b| *b == b'\n') {
        let Some(control) = line.strip_prefix(marker.as_bytes()) else {
            if let Some(open) = open.as_mut().filter(|o| !o.closed_body) {
                open.lines.push(line);
            }
            continue;
        };
        let control = String::from_utf8_lossy(control);
        // A file checked out with CRLF (the fixtures on Windows) or a
        // stray `\r` must not reach the status or the message.
        let control = control.trim_end_matches('\r');
        let mut words = control.splitn(3, ' ');
        let (verb, name, rest) = (words.next(), words.next(), words.next().unwrap_or(""));
        let Some(part) = name.and_then(SecurityPart::from_name) else {
            continue;
        };
        match verb {
            Some("BEGIN") => {
                if let Some(previous) = open.take() {
                    store(&mut results, previous, Err(Unavailable::Incomplete));
                }
                open = Some(Open {
                    part,
                    tool: UpdateTool::from_name(rest.trim()),
                    lines: Vec::new(),
                    closed_body: false,
                    error: None,
                });
            }
            Some("ERR") => {
                if let Some(open) = open.as_mut().filter(|o| o.part == part) {
                    open.closed_body = true;
                    open.error = Some(plain_text(rest, MAX_FIELD_BYTES).0);
                }
            }
            Some("END") => {
                if let Some(current) = open.take_if(|o| o.part == part) {
                    let outcome = status(rest.trim(), &current);
                    store(&mut results, current, outcome);
                }
            }
            _ => {}
        }
    }
    if let Some(previous) = open.take() {
        store(&mut results, previous, Err(Unavailable::Incomplete));
    }
    CombinedOutput { parts: results }
}

/// A part whose BEGIN was seen.
struct Open<'a> {
    part: SecurityPart,
    tool: Option<UpdateTool>,
    lines: Vec<&'a [u8]>,
    /// An ERR line came: what follows is not data.
    closed_body: bool,
    error: Option<String>,
}

fn store(results: &mut [PartResult], open: Open<'_>, outcome: Result<Vec<u8>, Unavailable>) {
    if let Some(slot) = results.iter_mut().find(|r| r.part == open.part) {
        slot.tool = open.tool;
        slot.outcome = outcome;
    }
}

fn status(status: &str, open: &Open<'_>) -> Result<Vec<u8>, Unavailable> {
    if let Some(code) = status.strip_prefix("exit:") {
        let code: Option<i32> = code.parse().ok();
        if code == Some(0) {
            return Ok(open.lines.join(&b'\n'));
        }
        return Err(Unavailable::Failed {
            exit_code: code,
            message: open.error.clone(),
        });
    }
    match status {
        "notinstalled" => Err(Unavailable::NotInstalled),
        "notfound" => Err(Unavailable::NotFound),
        _ => match status.strip_prefix("denied") {
            Some(rest) => Err(denied(rest.trim_start_matches(':'))),
            None => Err(Unavailable::Failed {
                exit_code: None,
                message: Some(plain_text(status, MAX_FIELD_BYTES).0),
            }),
        },
    }
}

/// `<uid>:<octal mode>` from `stat -c %u:%a`, maybe empty. Root-owned with
/// no group or other read bit needs root; anything else a grant could fix.
pub(super) fn denied(owner_mode: &str) -> Unavailable {
    let (uid, mode) = owner_mode.split_once(':').unwrap_or((owner_mode, ""));
    let owner_uid = uid.parse().ok();
    let mode = u32::from_str_radix(mode, 8).ok();
    match (owner_uid, mode) {
        (Some(0), Some(mode)) if mode & 0o044 == 0 => Unavailable::NeedsRoot,
        _ => Unavailable::PermissionDenied { owner_uid, mode },
    }
}
