//! Words and checks of the rules list: what a rule's condition says, how its threshold and
//! its hold are written and read back, and what an edit changes. Pure, so they are tested
//! without a window.

use senvakara_app::monitoring::{Condition, RemovedDefault, RuleEdit, RuleView};

use crate::{MonRemovedRule, MonRule};

use super::super::chart::{moment_text, OffsetFn};
use super::super::wording::{plain, sentence, NAME_CAP};
use super::entries::{muted_at, severity_word};

/// The longest hold: a rule that waits longer than a week never tells anything in time.
const LONGEST_HOLD_SECS: u64 = 7 * 86_400;

/// How long a mute lasts: seconds and the words in the list.
pub(super) const MUTE_CHOICES: [(i64, &str); 4] = [
    (3_600, "1 hour"),
    (28_800, "8 hours"),
    (86_400, "24 hours"),
    (604_800, "7 days"),
];

/// When a mute picked at `now_ms` ends; the first choice for a place outside the list.
pub(super) fn mute_until(now_ms: i64, choice: i32) -> i64 {
    let index = usize::try_from(choice)
        .ok()
        .filter(|index| *index < MUTE_CHOICES.len())
        .unwrap_or(0);
    now_ms + MUTE_CHOICES[index].0 * 1_000
}

/// "45 s", "5 min", "2 h", "1 d", and "1 h 30 min" for what is not whole.
pub(super) fn duration_text(secs: u64) -> String {
    let units = [(86_400, "d"), (3_600, "h"), (60, "min"), (1, "s")];
    let mut left = secs;
    let mut parts = Vec::new();
    for (size, word) in units {
        if left >= size {
            parts.push(format!("{} {word}", left / size));
            left %= size;
        }
    }
    if parts.is_empty() {
        "0 s".to_string()
    } else {
        parts.join(" ")
    }
}

/// A duration as it is typed back into a field: "90s", "5m", "2h", "1d".
pub(super) fn duration_field(secs: u64) -> String {
    match secs {
        0 => "0".to_string(),
        secs if secs % 86_400 == 0 => format!("{}d", secs / 86_400),
        secs if secs % 3_600 == 0 => format!("{}h", secs / 3_600),
        secs if secs % 60 == 0 => format!("{}m", secs / 60),
        secs => format!("{secs}s"),
    }
}

/// The seconds of "90", "90s", "5m", "2h" or "1d", or the sentence that says how to write
/// one.
pub(super) fn parse_duration(text: &str) -> Result<u64, String> {
    const HOW: &str = "Write a whole number of seconds, or a number with s, m, h or d: 90, \
                       90s, 5m, 2h, 1d.";
    let text = text.trim().to_lowercase();
    let (digits, scale) = match text.chars().last() {
        Some('s') => (&text[..text.len() - 1], 1),
        Some('m') => (&text[..text.len() - 1], 60),
        Some('h') => (&text[..text.len() - 1], 3_600),
        Some('d') => (&text[..text.len() - 1], 86_400),
        _ => (text.as_str(), 1),
    };
    let digits = digits.trim();
    if digits.is_empty() || !digits.chars().all(|c| c.is_ascii_digit()) {
        return Err(HOW.to_string());
    }
    digits
        .parse::<u64>()
        .ok()
        .and_then(|number| number.checked_mul(scale))
        .ok_or_else(|| HOW.to_string())
}

fn number(text: &str) -> Result<f64, String> {
    text.trim()
        .parse::<f64>()
        .ok()
        .filter(|value| value.is_finite())
        .ok_or_else(|| "Write the threshold as a number, such as 90 or 0.5.".to_string())
}

/// The unit of what a rule's signal measures, as it follows a number: "%" or "days". Empty for
/// a signal that is not listed here, so no unit is guessed for it.
pub(super) fn signal_unit(signal: &str) -> &'static str {
    match signal {
        "access.server_error_percent"
        | "disk.used_percent"
        | "pressure.cpu"
        | "pressure.memory"
        | "pressure.io" => "%",
        "tls.days_left" => "days",
        "errors.events_5m" => "events",
        "security.ssh_failed_logins_5m" => "failed logins",
        "security.critical_dependency_alerts" => "alerts",
        "service.restarts_15m" => "restarts",
        _ => "",
    }
}

/// What a rule's condition says, with how long it must hold. `unit` follows each number.
pub(super) fn condition_text(condition: &Condition, unit: &str, hold_secs: u64) -> String {
    let unit = if unit.is_empty() {
        String::new()
    } else {
        format!(" {unit}")
    };
    let what = match condition {
        Condition::Above { value } => format!("Above {value}{unit}"),
        Condition::Below { value } => format!("Below {value}{unit}"),
        Condition::Equal { value } => format!("Equal to {value}{unit}"),
        Condition::NotEqual { value } => format!("Not equal to {value}{unit}"),
        Condition::Outside { low, high } => format!("Outside {low} to {high}{unit}"),
        Condition::StateIs { any_of } => format!(
            "State is {}",
            any_of
                .iter()
                .map(|word| plain(word, NAME_CAP))
                .collect::<Vec<_>>()
                .join(" or ")
        ),
        Condition::Changed => return "On every change".to_string(),
        Condition::NoDataFor { secs } => {
            return format!("No data for {}", duration_text(*secs));
        }
    };
    if hold_secs == 0 {
        format!("{what}, at once")
    } else {
        format!("{what}, held for {}", duration_text(hold_secs))
    }
}

/// The label of the threshold field; empty when the condition has no number to edit.
pub(super) fn threshold_label(condition: &Condition) -> &'static str {
    match condition {
        Condition::Above { .. } => "Fires above",
        Condition::Below { .. } => "Fires below",
        Condition::Equal { .. } => "Fires at exactly",
        Condition::NotEqual { .. } => "Fires when not",
        Condition::Outside { .. } => "Low, high",
        Condition::NoDataFor { .. } => "Silence before it fires",
        Condition::StateIs { .. } | Condition::Changed => "",
    }
}

/// The threshold as the field shows it.
pub(super) fn threshold_text(condition: &Condition) -> String {
    match condition {
        Condition::Above { value }
        | Condition::Below { value }
        | Condition::Equal { value }
        | Condition::NotEqual { value } => format!("{value}"),
        Condition::Outside { low, high } => format!("{low}, {high}"),
        Condition::NoDataFor { secs } => duration_field(*secs),
        Condition::StateIs { .. } | Condition::Changed => String::new(),
    }
}

/// The condition with the threshold the field holds, or why the text cannot be one.
pub(super) fn with_threshold(condition: &Condition, text: &str) -> Result<Condition, String> {
    Ok(match condition {
        Condition::Above { .. } => Condition::Above {
            value: number(text)?,
        },
        Condition::Below { .. } => Condition::Below {
            value: number(text)?,
        },
        Condition::Equal { .. } => Condition::Equal {
            value: number(text)?,
        },
        Condition::NotEqual { .. } => Condition::NotEqual {
            value: number(text)?,
        },
        Condition::Outside { .. } => {
            let (low, high) = text.split_once(',').ok_or_else(|| {
                "Write the low and the high number with a comma between them: 10, 20.".to_string()
            })?;
            let (low, high) = (number(low)?, number(high)?);
            if low >= high {
                return Err("The low number must be smaller than the high one.".to_string());
            }
            Condition::Outside { low, high }
        }
        Condition::NoDataFor { .. } => {
            let secs = parse_duration(text)?;
            if secs == 0 {
                return Err("The silence must last at least one second.".to_string());
            }
            Condition::NoDataFor { secs }
        }
        Condition::StateIs { .. } | Condition::Changed => condition.clone(),
    })
}

/// What saving the editor changes: the fields that differ from the rule, checked. An edit
/// that changes nothing is empty.
pub(super) fn edit_of(rule: &RuleView, threshold: &str, hold: &str) -> Result<RuleEdit, String> {
    let condition = with_threshold(&rule.rule.condition, threshold)?;
    let hold_secs = parse_duration(hold).map_err(|how| format!("Hold: {how}"))?;
    if hold_secs > LONGEST_HOLD_SECS {
        return Err(format!(
            "Hold: at most {}. A rule that waits longer tells nothing in time.",
            duration_text(LONGEST_HOLD_SECS)
        ));
    }
    Ok(RuleEdit {
        condition: (condition != rule.rule.condition).then_some(condition),
        hold_secs: (hold_secs != rule.rule.hold_secs).then_some(hold_secs),
        ..RuleEdit::default()
    })
}

/// The hold as the field shows it.
pub(super) fn hold_text(rule: &RuleView) -> String {
    duration_field(rule.rule.hold_secs)
}

/// The shape and the word of a rule. `firing` says that the inbox has an open entry of it;
/// Pending and No data are not told apart from "no open alert" here.
pub(super) fn rule_state(
    rule: &RuleView,
    firing: bool,
    now_ms: i64,
    offset: OffsetFn,
) -> (&'static str, String) {
    if !rule.rule.enabled {
        return ("idle", "Off".to_string());
    }
    match rule.rule.muted_until_ms {
        Some(until) if now_ms < until => (
            "idle",
            format!("Muted until {}", moment_text(until, offset)),
        ),
        _ if firing => ("attention", "Firing".to_string()),
        _ => ("live", "No open alert".to_string()),
    }
}

/// One row of the rules list. `subject` is the name of the component or host it covers.
pub(super) fn rule_row(
    rule: &RuleView,
    subject: &str,
    firing: bool,
    now_ms: i64,
    offset: OffsetFn,
) -> MonRule {
    let (tone, state) = rule_state(rule, firing, now_ms, offset);
    let unit = signal_unit(rule.rule.signal.as_str());
    let condition = condition_text(&rule.rule.condition, unit, rule.rule.hold_secs);
    MonRule {
        id: rule.rule.id.as_str().into(),
        name: plain(&rule.rule.name, NAME_CAP).into(),
        description: sentence(&rule.rule.description).into(),
        condition: if subject.is_empty() {
            condition.into()
        } else {
            format!("{condition}  ·  {}", plain(subject, NAME_CAP)).into()
        },
        severity: severity_word(rule.rule.severity).into(),
        tone: tone.into(),
        state: state.into(),
        enabled: rule.rule.enabled,
        muted: rule.rule.enabled && muted_at(rule.rule.muted_until_ms, now_ms),
        is_default: rule.default_key.is_some(),
        threshold_label: threshold_label(&rule.rule.condition).into(),
        threshold_unit: if matches!(rule.rule.condition, Condition::NoDataFor { .. }) {
            ""
        } else {
            unit
        }
        .into(),
    }
}

pub(super) fn removed_row(removed: &RemovedDefault, subject: &str) -> MonRemovedRule {
    MonRemovedRule {
        id: removed.rule_id.as_str().into(),
        name: plain(&removed.name, NAME_CAP).into(),
        subject: plain(subject, NAME_CAP).into(),
    }
}

/// What removing a rule does, said before it happens.
pub(super) fn remove_body(is_default: bool) -> String {
    if is_default {
        "The rule stops being checked and its open alert closes. It came with a component, so \
         it stays listed under \"Removed default rules\" and can be restored there."
            .to_string()
    } else {
        "The rule stops being checked and its open alert closes. It cannot be restored.".to_string()
    }
}

#[cfg(test)]
mod tests;
