//! The dialog of a check and the form of a maintenance window: what their fields say as a
//! [`CheckDraft`] or a [`MaintenanceEntry`], and the fields of a check that is edited.
//!
//! The form only reads numbers and picks the kind; the backend checks addresses, ranges and
//! names once more before anything is sent to the hub.

use senvakara_app::monitoring::{
    BodyMatch, CheckDraft, CheckView, HttpMethod, HttpTarget, MaintenanceEntry, MaintenanceWindow,
    StatusWindow, Target,
};

use super::super::chart::{from_wall_clock, parse_moment, OffsetFn};
use super::words::kind_index;

/// The most bytes of a body a check reads to match it, as the hub's default.
const BODY_BYTES: u32 = 64 * 1024;

/// The fields of the check dialog, as text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Fields {
    /// A place in `words::KINDS`.
    pub(super) kind: i32,
    pub(super) name: String,
    pub(super) interval: String,
    pub(super) timeout: String,
    pub(super) failures: String,
    pub(super) window: String,
    pub(super) private: bool,
    pub(super) url: String,
    /// 0 GET, 1 HEAD.
    pub(super) method: i32,
    pub(super) accepted: String,
    /// 0 nothing, 1 text, 2 regular expression, 3 JSON path.
    pub(super) body_kind: i32,
    pub(super) body: String,
    pub(super) equals: String,
    pub(super) follow: bool,
    pub(super) host: String,
    pub(super) port: String,
    pub(super) expect: String,
    pub(super) warn_days: String,
    pub(super) period: String,
    pub(super) grace: String,
}

impl Default for Fields {
    /// A new HTTP check with the hub's defaults.
    fn default() -> Fields {
        Fields {
            kind: 0,
            name: String::new(),
            interval: "60".into(),
            timeout: "10".into(),
            failures: "3".into(),
            window: "5".into(),
            private: false,
            url: String::new(),
            method: 0,
            accepted: "200-299".into(),
            body_kind: 0,
            body: String::new(),
            equals: String::new(),
            follow: true,
            host: String::new(),
            port: String::new(),
            expect: String::new(),
            warn_days: "14".into(),
            period: "86400".into(),
            grace: "600".into(),
        }
    }
}

/// The dialog's fields for a check that is edited.
pub(super) fn fields_of(check: &CheckView) -> Fields {
    let spec = &check.spec;
    let mut fields = Fields {
        kind: kind_index(&spec.target) as i32,
        name: spec.name.clone(),
        interval: spec.interval_secs.to_string(),
        timeout: spec.timeout_secs.to_string(),
        failures: spec.window.failures.to_string(),
        window: spec.window.checks.to_string(),
        private: spec.allow_private,
        ..Fields::default()
    };
    match &spec.target {
        Target::Http(http) => {
            fields.url = http.url.clone();
            fields.method = i32::from(http.method == HttpMethod::Head);
            fields.accepted = http.accepted.join(", ");
            fields.follow = http.follow_redirects;
            match &http.body {
                None => {}
                Some(BodyMatch::Text { text }) => {
                    fields.body_kind = 1;
                    fields.body = text.clone();
                }
                Some(BodyMatch::Regex { pattern }) => {
                    fields.body_kind = 2;
                    fields.body = pattern.clone();
                }
                Some(BodyMatch::Json { path, equals }) => {
                    fields.body_kind = 3;
                    fields.body = path.clone();
                    fields.equals = equals
                        .as_ref()
                        .map(|value| value.to_string())
                        .unwrap_or_default();
                }
            }
        }
        Target::Tcp { host, port } => {
            fields.host = host.clone();
            fields.port = port.to_string();
        }
        Target::Dns { name, expect } => {
            fields.host = name.clone();
            fields.expect = expect
                .map(|address| address.to_string())
                .unwrap_or_default();
        }
        Target::Certificate {
            host,
            port,
            warn_days,
        } => {
            fields.host = host.clone();
            fields.port = port.to_string();
            fields.warn_days = warn_days.to_string();
        }
        Target::Ping { host } => fields.host = host.clone(),
        Target::Heartbeat {
            period_secs,
            grace_secs,
            ..
        } => {
            fields.period = period_secs.to_string();
            fields.grace = grace_secs.to_string();
        }
    }
    fields
}

fn whole<T: std::str::FromStr>(text: &str, what: &str) -> Result<T, String> {
    text.trim()
        .parse()
        .map_err(|_| format!("{what} needs a whole number."))
}

fn needed(text: &str, what: &str) -> Result<String, String> {
    let text = text.trim();
    if text.is_empty() {
        Err(format!("Enter {what}."))
    } else {
        Ok(text.to_string())
    }
}

/// The port of a field that may be left empty for `default`.
fn port(text: &str, default: Option<u16>) -> Result<u16, String> {
    match (text.trim(), default) {
        ("", Some(default)) => Ok(default),
        ("", None) => Err("Enter the port.".to_string()),
        (text, _) => whole(text, "The port"),
    }
}

fn body_of(fields: &Fields) -> Result<Option<BodyMatch>, String> {
    Ok(match fields.body_kind {
        1 => Some(BodyMatch::Text {
            text: needed(&fields.body, "the text the body must contain")?,
        }),
        2 => Some(BodyMatch::Regex {
            pattern: needed(&fields.body, "the regular expression")?,
        }),
        3 => {
            let equals = fields.equals.trim();
            Some(BodyMatch::Json {
                path: needed(&fields.body, "the JSON path")?,
                equals: if equals.is_empty() {
                    None
                } else {
                    Some(serde_json::from_str(equals).map_err(|_| {
                        "\"Equals\" needs a JSON value: \"ok\" with its quotes, 200 or true."
                            .to_string()
                    })?)
                },
            })
        }
        _ => None,
    })
}

fn target_of(fields: &Fields) -> Result<Target, String> {
    Ok(match fields.kind {
        1 => Target::Tcp {
            host: needed(&fields.host, "the host")?,
            port: port(&fields.port, None)?,
        },
        2 => Target::Dns {
            name: needed(&fields.host, "the name to resolve")?,
            expect: match fields.expect.trim() {
                "" => None,
                text => Some(text.parse().map_err(|_| {
                    "The expected address needs an IPv4 or IPv6 address.".to_string()
                })?),
            },
        },
        3 => Target::Certificate {
            host: needed(&fields.host, "the host")?,
            port: port(&fields.port, Some(443))?,
            warn_days: whole(&fields.warn_days, "The days ahead")?,
        },
        4 => Target::Ping {
            host: needed(&fields.host, "the host")?,
        },
        5 => Target::Heartbeat {
            // The app makes the token of a new check and keeps the one of an edited check.
            token: None,
            period_secs: whole(&fields.period, "The period")?,
            grace_secs: whole(&fields.grace, "The grace")?,
        },
        _ => Target::Http(HttpTarget {
            url: needed(&fields.url, "the address")?,
            method: if fields.method == 1 {
                HttpMethod::Head
            } else {
                HttpMethod::Get
            },
            accepted: fields
                .accepted
                .split(',')
                .map(str::trim)
                .filter(|part| !part.is_empty())
                .map(str::to_string)
                .collect(),
            body: body_of(fields)?,
            follow_redirects: fields.follow,
            max_body_bytes: BODY_BYTES,
        }),
    })
}

/// The check the fields describe, standing for `component_id`, or the sentence that says
/// which field is wrong.
pub(super) fn draft_of(
    fields: &Fields,
    component_id: Option<String>,
) -> Result<CheckDraft, String> {
    let target = target_of(fields)?;
    let heartbeat = matches!(target, Target::Heartbeat { .. });
    let defaults = Fields::default();
    // A heartbeat is not run by the hub: its dialog has no interval, timeout or window.
    let pick = |own: &String, default: &String| {
        if heartbeat {
            default.clone()
        } else {
            own.clone()
        }
    };
    Ok(CheckDraft {
        name: needed(&fields.name, "a name for the check")?,
        interval_secs: whole(&pick(&fields.interval, &defaults.interval), "The interval")?,
        timeout_secs: whole(&pick(&fields.timeout, &defaults.timeout), "The timeout")?,
        window: StatusWindow {
            checks: whole(
                &pick(&fields.window, &defaults.window),
                "\"Of the last checks\"",
            )?,
            failures: whole(&pick(&fields.failures, &defaults.failures), "\"Failures\"")?,
        },
        allow_private: fields.private && !heartbeat,
        target,
        component_id,
    })
}

/// What the maintenance form holds.
pub(super) struct WindowFields<'a> {
    pub(super) label: &'a str,
    pub(super) weekly: bool,
    /// Once: local date and time, "2026-12-24 22:00".
    pub(super) start: &'a str,
    pub(super) end: &'a str,
    /// Weekly: 0 is Monday.
    pub(super) weekday: i32,
    /// Weekly: "02:00", UTC.
    pub(super) time: &'a str,
    pub(super) minutes: &'a str,
}

/// "02:00" as minutes after midnight.
fn minute_of_day(text: &str) -> Option<u16> {
    let (hours, minutes) = text.trim().split_once(':')?;
    let (hours, minutes): (u16, u16) = (hours.parse().ok()?, minutes.parse().ok()?);
    (hours < 24 && minutes < 60).then_some(hours * 60 + minutes)
}

/// The window the form describes for `check_id` (`None`: every check), or the sentence that
/// says which field is wrong. `offset` is the computer's zone, for a window that runs once.
pub(super) fn window_of(
    fields: &WindowFields,
    check_id: Option<String>,
    offset: OffsetFn,
) -> Result<MaintenanceEntry, String> {
    let label = needed(fields.label, "a label for the window")?;
    let window = if fields.weekly {
        MaintenanceWindow::Weekly {
            weekday: u8::try_from(fields.weekday)
                .ok()
                .filter(|day| *day < 7)
                .ok_or("Pick the day of the week.")?,
            start_minute: minute_of_day(fields.time)
                .ok_or("Write the start as HH:MM in UTC, such as 02:00.")?,
            duration_mins: whole(fields.minutes, "The length in minutes")?,
        }
    } else {
        let start_ms = from_wall_clock(parse_moment(fields.start)?, offset);
        let end_ms = from_wall_clock(parse_moment(fields.end)?, offset);
        if end_ms <= start_ms {
            return Err("The window must end after it starts.".to_string());
        }
        MaintenanceWindow::Once { start_ms, end_ms }
    };
    Ok(MaintenanceEntry {
        check_id,
        window,
        label,
    })
}

#[cfg(test)]
mod tests;
