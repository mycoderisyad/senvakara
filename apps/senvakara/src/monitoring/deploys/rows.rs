//! What the Deploys tab draws from what the providers answered: the list of deployments and
//! runs, the lists of one component, its requests and a build log. Pure, so they are tested
//! without a window. Every text of a provider is plain and cut; data that is missing becomes
//! its reason, never a zero.

use senvakara_app::monitoring::{
    AlertList, DeployEntry, DeployGap, DeploysView, DomainView, Fetched, HealthView, LogEntry,
    SecurityAlert, SecurityAlertsView, TrafficView,
};
use slint::{ModelRc, VecModel};

use crate::{MonDeploy, MonLogLine, MonSecRow, MonSecSection};

use super::super::chart::{moment_text, OffsetFn, Series};
use super::super::wording::{count, plain, sentence, unavailable, NAME_CAP};

/// The longest commit message, alert title or domain shown on a row.
const TITLE_CAP: usize = 160;
/// The longest line of a build log; a longer one ends in "...".
pub(super) const LOG_LINE_CAP: usize = 400;
/// The most lines of a build log the dialog holds.
pub(super) const LOG_LINES: usize = 2_000;
/// The characters of a commit id that are shown.
const SHA_LENGTH: usize = 7;

/// What a provider offers for one component, by its locator.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Offers {
    pub(super) health: bool,
    pub(super) domains: bool,
    pub(super) traffic: bool,
    pub(super) alerts: bool,
}

/// What is asked for a component with this locator: only what its provider has, so no call
/// is spent on an answer that is known to be "not offered".
pub(super) fn offers(locator: &str) -> Offers {
    let scheme = locator.split_once(':').map_or("", |(scheme, _)| scheme);
    match scheme {
        "vercel" => Offers {
            domains: true,
            ..Offers::default()
        },
        "cloudflare-worker" | "cloudflare-zone" => Offers {
            traffic: true,
            ..Offers::default()
        },
        "supabase" => Offers {
            health: true,
            traffic: true,
            ..Offers::default()
        },
        "github" => Offers {
            alerts: true,
            ..Offers::default()
        },
        _ => Offers::default(),
    }
}

/// The provider's state word with its shape: finished well, failed, or still under way.
pub(super) fn state_view(state: &str) -> (&'static str, String) {
    let word = plain(&state.replace(['_', '-'], " "), NAME_CAP);
    let tone = match word.to_lowercase().as_str() {
        "ready" | "success" | "succeeded" | "active" | "healthy" | "completed" => "live",
        "failed" | "failure" | "error" | "canceled" | "cancelled" | "timed out" | "unhealthy" => {
            "attention"
        }
        _ => "idle",
    };
    let mut letters = word.chars();
    let word = match letters.next() {
        Some(first) => first.to_uppercase().chain(letters).collect(),
        None => "Unknown".to_string(),
    };
    (tone, word)
}

fn provider_label(provider: &str) -> &'static str {
    match provider {
        "vercel" => "Vercel",
        "cloudflare" => "Cloudflare",
        "github" => "GitHub Actions",
        _ => "Provider",
    }
}

/// Whether the provider keeps a build log of this entry that the app can read.
pub(super) fn has_build_log(entry: &DeployEntry) -> bool {
    entry.item.provider == "vercel"
}

/// One row of the list. `log` is the place to hand back for its build log.
pub(super) fn deploy_row(entry: &DeployEntry, log: Option<usize>, offset: OffsetFn) -> MonDeploy {
    let item = &entry.item;
    let (tone, state) = state_view(&item.state);
    let title = item
        .message
        .as_deref()
        .map(|message| plain(message, TITLE_CAP))
        .filter(|message| !message.is_empty())
        .unwrap_or_else(|| "No commit message from the provider".to_string());
    let mut parts = vec![
        plain(&entry.component, NAME_CAP),
        provider_label(&item.provider).to_string(),
    ];
    let optional = [&item.environment, &item.branch];
    parts.extend(
        optional
            .into_iter()
            .flatten()
            .map(|text| plain(text, NAME_CAP))
            .filter(|text| !text.is_empty()),
    );
    if let Some(sha) = &item.sha {
        let short: String = plain(sha, NAME_CAP).chars().take(SHA_LENGTH).collect();
        if !short.is_empty() {
            parts.push(short);
        }
    }
    if let Some(author) = &item.author {
        parts.push(format!("by {}", plain(author, NAME_CAP)));
    }
    MonDeploy {
        tone: tone.into(),
        state: state.into(),
        title: title.into(),
        detail: parts.join("  ·  ").into(),
        when: item
            .at_ms
            .map_or_else(
                || "Time not given".to_string(),
                |at| moment_text(at, offset),
            )
            .into(),
        log: log.map_or(-1, |index| index as i32),
    }
}

/// The components whose deployments could not be read, each with its reason.
pub(super) fn gap_section(gaps: &[DeployGap]) -> MonSecSection {
    let rows: Vec<MonSecRow> = gaps
        .iter()
        .map(|gap| MonSecRow {
            tone: "idle".into(),
            mark: "Not available".into(),
            text: format!(
                "{}: {}",
                plain(&gap.component, NAME_CAP),
                gap_text(&unavailable(&gap.unavailable))
            )
            .into(),
            detail: "".into(),
            mono: false,
        })
        .collect();
    MonSecSection {
        title: "Not read".into(),
        note: "".into(),
        rows: ModelRc::new(VecModel::from(rows)),
    }
}

/// The reason without its "Not available: " lead, for a row that already carries that mark.
fn gap_text(text: &str) -> &str {
    text.strip_prefix("Not available: ").unwrap_or(text)
}

/// What the tab says above the list once a read is back.
pub(super) fn status_text(view: &DeploysView) -> String {
    let mut text = match view.entries.len() {
        0 => "No deployment or run was found.".to_string(),
        n => format!("{} read, newest first.", count(n, "entry", "entries")),
    };
    if !view.gaps.is_empty() {
        text.push_str(&format!(
            " {} could not be read and {} why below.",
            count(view.gaps.len(), "component", "components"),
            if view.gaps.len() == 1 { "says" } else { "say" }
        ));
    }
    text
}

fn section(title: &str, note: String, rows: Vec<MonSecRow>) -> MonSecSection {
    MonSecSection {
        title: title.into(),
        note: note.into(),
        rows: ModelRc::new(VecModel::from(rows)),
    }
}

/// Health per service of a managed database.
pub(super) fn health_section(health: &Fetched<HealthView>) -> MonSecSection {
    let view = match health {
        Ok(view) => view,
        Err(gap) => return section("Health", unavailable(gap), Vec::new()),
    };
    let rows: Vec<MonSecRow> = view
        .services
        .iter()
        .map(|service| {
            let (tone, mark) = state_view(&service.health);
            MonSecRow {
                tone: tone.into(),
                mark: mark.into(),
                text: plain(&service.service, NAME_CAP).into(),
                detail: service
                    .error
                    .as_deref()
                    .map(sentence)
                    .unwrap_or_default()
                    .into(),
                mono: false,
            }
        })
        .collect();
    let note = if rows.is_empty() {
        "The provider listed no service.".to_string()
    } else {
        format!("Overall: {}.", state_view(&view.overall).1)
    };
    section("Health", note, rows)
}

/// The domains of a hosted project.
pub(super) fn domain_section(domains: &Fetched<Vec<DomainView>>) -> MonSecSection {
    let list = match domains {
        Ok(list) => list,
        Err(gap) => return section("Domains", unavailable(gap), Vec::new()),
    };
    let rows: Vec<MonSecRow> = list
        .iter()
        .map(|domain| {
            let (tone, mark) = if domain.verified {
                ("live", "Verified")
            } else {
                ("attention", "Not verified")
            };
            MonSecRow {
                tone: tone.into(),
                mark: mark.into(),
                text: plain(&domain.name, TITLE_CAP).into(),
                detail: domain
                    .redirect
                    .as_deref()
                    .map(|to| format!("Redirects to {}", plain(to, NAME_CAP)))
                    .unwrap_or_default()
                    .into(),
                mono: true,
            }
        })
        .collect();
    let note = if rows.is_empty() {
        "This project has no domain.".to_string()
    } else {
        String::new()
    };
    section("Domains", note, rows)
}

fn alert_row(alert: &SecurityAlert) -> MonSecRow {
    let severity = alert
        .severity
        .as_deref()
        .map(|severity| state_view(severity).1)
        .unwrap_or_else(|| "Open".to_string());
    MonSecRow {
        tone: "attention".into(),
        mark: severity.into(),
        text: format!("#{}  {}", alert.number, plain(&alert.title, TITLE_CAP)).into(),
        detail: alert
            .created_at
            .as_deref()
            .map(|at| plain(at, NAME_CAP))
            .unwrap_or_default()
            .into(),
        mono: false,
    }
}

fn alert_section(title: &str, list: &AlertList) -> MonSecSection {
    match list {
        AlertList::Listed { items, more } => {
            let note = match (items.is_empty(), more) {
                (true, _) => "No open alert.".to_string(),
                (false, true) => "GitHub has more open alerts than are listed here.".to_string(),
                (false, false) => String::new(),
            };
            section(title, note, items.iter().map(alert_row).collect())
        }
        AlertList::NotEnabled => section(
            title,
            "Not available: this is not switched on for the repository. Switch it on in the \
             repository's security settings on GitHub."
                .to_string(),
            Vec::new(),
        ),
        AlertList::NoPermission => section(
            title,
            "Not available: the GitHub account or the app's permissions do not allow reading \
             these alerts."
                .to_string(),
            Vec::new(),
        ),
        AlertList::NeedsAddOn => section(
            title,
            "Not available: on a private repository this needs a paid GitHub add-on.".to_string(),
            Vec::new(),
        ),
        AlertList::Unavailable { gap } => section(title, unavailable(gap), Vec::new()),
    }
}

/// The open security alerts of a repository, one list per kind.
pub(super) fn alert_sections(alerts: &Fetched<SecurityAlertsView>) -> Vec<MonSecSection> {
    match alerts {
        Ok(view) => vec![
            alert_section("Dependabot alerts", &view.dependabot),
            alert_section("Code scanning alerts", &view.code_scanning),
            alert_section("Secret scanning alerts", &view.secret_scanning),
        ],
        Err(gap) => vec![section("Security alerts", unavailable(gap), Vec::new())],
    }
}

/// The lines of the requests chart: requests, and errors where the provider counts them.
/// `interval_ms` is the distance between two points, so a missing one is drawn as a gap.
pub(super) fn traffic_series(view: &TrafficView) -> Vec<Series> {
    let timed: Vec<(i64, u64, Option<u64>)> = view
        .points
        .iter()
        .filter_map(|point| Some((point.time_ms?, point.requests, point.errors)))
        .collect();
    if timed.is_empty() {
        return Vec::new();
    }
    let interval_ms = timed
        .windows(2)
        .map(|pair| pair[1].0 - pair[0].0)
        .filter(|step| *step > 0)
        .min()
        .unwrap_or(60_000);
    let mut series = vec![Series {
        label: "Requests".to_string(),
        colour: 0,
        interval_ms,
        points: timed.iter().map(|(at, n, _)| (*at, *n as f64)).collect(),
    }];
    if timed.iter().any(|(_, _, errors)| errors.is_some()) {
        series.push(Series {
            label: "Errors".to_string(),
            colour: 3,
            interval_ms,
            points: timed
                .iter()
                .filter_map(|(at, _, errors)| Some((*at, (*errors)? as f64)))
                .collect(),
        });
    }
    series
}

/// What is said under the requests chart: the sum, what the provider notes, or why there is
/// no chart.
pub(super) fn traffic_note(traffic: &Fetched<TrafficView>) -> String {
    let view = match traffic {
        Ok(view) => view,
        Err(gap) => return format!("Requests. {}", unavailable(gap)),
    };
    let total: u64 = view.points.iter().map(|point| point.requests).sum();
    let mut text = if view.points.is_empty() {
        "The provider counted no request in the last 24 hours.".to_string()
    } else {
        format!(
            "{} in the last 24 hours.",
            count(total as usize, "request", "requests")
        )
    };
    if let Some(note) = view.note.as_deref().map(sentence) {
        if !note.is_empty() {
            text.push(' ');
            text.push_str(&note);
        }
    }
    text
}

fn log_tone(level: &str) -> &'static str {
    match level.to_lowercase().as_str() {
        "error" | "fatal" => "error",
        "warning" | "warn" => "warn",
        "debug" => "faint",
        _ => "",
    }
}

/// The lines of a build log: at most [`LOG_LINES`], the newest kept, each on one row.
pub(super) fn log_lines(entries: &[LogEntry], offset: OffsetFn) -> Vec<MonLogLine> {
    let skipped = entries.len().saturating_sub(LOG_LINES);
    entries[skipped..]
        .iter()
        .map(|entry| MonLogLine {
            time: entry
                .time_ms
                .map(|at| moment_text(at, offset))
                .unwrap_or_default()
                .into(),
            level: if entry.level.trim().is_empty() {
                "-".into()
            } else {
                plain(&entry.level, 8).to_uppercase().into()
            },
            tone: log_tone(&entry.level).into(),
            source: entry
                .source
                .as_deref()
                .map(|source| plain(source, NAME_CAP))
                .unwrap_or_default()
                .into(),
            text: plain(&entry.message, LOG_LINE_CAP).into(),
        })
        .collect()
}

/// What the build log dialog says above its lines.
pub(super) fn log_status(lines: usize) -> String {
    match lines {
        0 => "The provider has no line for this build.".to_string(),
        n if n > LOG_LINES => {
            format!("The last {LOG_LINES} of {n} lines. A long line ends in \"...\".")
        }
        n => format!(
            "{}. A long line ends in \"...\".",
            count(n, "line", "lines")
        ),
    }
}

#[cfg(test)]
mod tests;
