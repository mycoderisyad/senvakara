//! Words and numbers of the Monitoring section: what a kind is called, how a value is written
//! and how text that came from a host is made safe to show.

use senvakara_app::monitoring::{Reason, Unavailable};
use senvakara_app::CoreError;

use crate::inventory::friendly_with;

use super::chart::{format_value, Unit};

/// The longest name of a component, a unit or a container the section shows.
pub(super) const NAME_CAP: usize = 80;
/// The longest sentence it shows from a host or the backend.
pub(super) const SENTENCE_CAP: usize = 240;

/// What a missing value says in a table.
pub(super) const NOT_AVAILABLE: &str = "Not available";

/// Text from a host (a unit, container or site name, a reason) as plain text of at most `max`
/// characters on one line: control characters become spaces and a longer text ends in "...".
/// It is data, shown as it is and never interpreted.
pub(super) fn plain(text: &str, max: usize) -> String {
    let one_line: String = text
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let trimmed = one_line.trim();
    if trimmed.chars().count() <= max {
        return trimmed.to_string();
    }
    let kept: String = trimmed.chars().take(max.saturating_sub(3)).collect();
    format!("{}...", kept.trim_end())
}

/// `text` as a sentence: capped, and closed with a full stop when it has no end mark.
pub(super) fn sentence(text: &str) -> String {
    let text = plain(text, SENTENCE_CAP);
    if text.is_empty() || text.ends_with(['.', '!', '?']) {
        text
    } else {
        format!("{text}.")
    }
}

/// A failed read of a tab as a sentence that says what to check. The backend refuses a read
/// with a conflict when the section is not on screen.
pub(super) fn said(error: &CoreError) -> String {
    friendly_with(
        error,
        "Monitoring reads a host only while it is on screen. Try again.",
    )
}

/// Why provider data is not shown, as the provider's or the backend's own sentence. A rate
/// limit or this app's own budget also says when to try again; no number stands in for the
/// data.
pub(super) fn unavailable(gap: &Unavailable) -> String {
    let mut text = format!("Not available: {}", sentence(&gap.sentence));
    if let Reason::RateLimited { retry_after_secs } | Reason::Budget { retry_after_secs } =
        gap.reason
    {
        if retry_after_secs > 0 {
            text.push_str(&format!(" Read again in {retry_after_secs} s."));
        }
    }
    text
}

/// The stored kind of a component in words.
pub(super) fn kind_label(kind: &str) -> &'static str {
    match kind {
        "service.container" => "Docker container",
        "service.compose" => "Compose project",
        "service.systemd" => "systemd service",
        "service.process" => "Bare process",
        "web_server_site" => "Web server site",
        "web_endpoint" => "Web endpoint",
        "provider_deployment" => "Hosted deployment",
        "managed_database" => "Managed database",
        "repository" => "Repository",
        "error_project" => "Error project",
        _ => "Component",
    }
}

/// The heading of a kind in the scan's list of proposals.
pub(super) fn kind_heading(kind: &str) -> &'static str {
    match kind {
        "service.container" => "Docker containers",
        "service.compose" => "Compose projects",
        "service.systemd" => "systemd services",
        "service.process" => "Bare processes (approximate)",
        "web_server_site" => "Web server sites",
        _ => "Other",
    }
}

/// Whether a component of this kind has charts of its own: a service on a host.
pub(super) fn has_resource_use(kind: &str) -> bool {
    kind.starts_with("service.")
}

/// Whether a scan of a host can add a component of this kind, so a removed one can come back
/// that way. A web endpoint, a hosted deployment or an error project is only added by hand.
pub(super) fn scan_adds(kind: &str) -> bool {
    has_resource_use(kind) || kind == "web_server_site"
}

/// "A" or "An" for the start of a sentence about `noun`, by the first letter of the noun.
pub(super) fn a_or_an(noun: &str) -> &'static str {
    match noun.chars().next().map(|c| c.to_ascii_lowercase()) {
        Some('a' | 'e' | 'i' | 'o' | 'u') => "An",
        _ => "A",
    }
}

/// CPU in percent of one core, as `docker stats` and `systemd-cgtop` write it.
pub(super) fn percent(value: f64) -> String {
    format!("{value:.1} %")
}

pub(super) fn bytes(value: u64) -> String {
    format_value(Unit::Bytes, value as f64)
}

/// "3 apps", "1 host".
pub(super) fn count(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sentence_takes_an_before_a_vowel() {
        assert_eq!(a_or_an("error project"), "An");
        assert_eq!(a_or_an("web endpoint"), "A");
        assert_eq!(a_or_an(""), "A");
    }

    #[test]
    fn only_a_scan_proposes_services_and_sites() {
        assert!(scan_adds("service.systemd"));
        assert!(scan_adds("web_server_site"));
        assert!(!scan_adds("web_endpoint"));
        assert!(!scan_adds("provider_deployment"));
        assert!(!scan_adds("error_project"));
    }

    #[test]
    fn host_text_is_shown_on_one_line_and_cut_at_the_cap() {
        assert_eq!(plain("  nginx.service \n", NAME_CAP), "nginx.service");
        assert_eq!(plain("a\tb\u{1b}[31mc", NAME_CAP), "a b [31mc");
        let long = "x".repeat(200);
        let cut = plain(&long, NAME_CAP);
        assert_eq!(cut.chars().count(), NAME_CAP);
        assert!(cut.ends_with("..."));
    }

    #[test]
    fn a_sentence_ends_with_a_full_stop_once() {
        assert_eq!(sentence("nginx is not running"), "nginx is not running.");
        assert_eq!(sentence("Scan again."), "Scan again.");
        assert_eq!(sentence(""), "");
    }

    #[test]
    fn missing_provider_data_is_its_sentence_and_a_limit_says_when_to_read_again() {
        let gap = |reason: Reason| Unavailable {
            reason,
            sentence: "The plan does not\tinclude runtime logs".into(),
        };
        assert_eq!(
            unavailable(&gap(Reason::PlanLimit)),
            "Not available: The plan does not include runtime logs."
        );
        assert_eq!(
            unavailable(&gap(Reason::RateLimited {
                retry_after_secs: 40
            })),
            "Not available: The plan does not include runtime logs. Read again in 40 s."
        );
        assert!(unavailable(&gap(Reason::Budget {
            retry_after_secs: 0
        }))
        .ends_with("runtime logs."));
    }

    #[test]
    fn every_kind_a_scan_finds_has_a_name_and_a_heading() {
        for kind in [
            "service.container",
            "service.compose",
            "service.systemd",
            "service.process",
            "web_server_site",
        ] {
            assert_ne!(kind_label(kind), "Component", "{kind}");
            assert_ne!(kind_heading(kind), "Other", "{kind}");
        }
        assert!(has_resource_use("service.systemd"));
        assert!(!has_resource_use("web_server_site"));
    }

    #[test]
    fn numbers_are_written_as_the_hosts_own_tools_write_them() {
        assert_eq!(percent(182.04), "182.0 %");
        assert_eq!(percent(0.0), "0.0 %");
        assert_eq!(bytes(1_610_612_736), "1.5 GiB");
        assert_eq!(count(1, "app", "apps"), "1 app");
        assert_eq!(count(3, "host", "hosts"), "3 hosts");
    }
}
