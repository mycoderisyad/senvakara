//! The words of the Hub page: what its state is called, what the setup dialog's fields mean
//! as options, and why something cannot be done.

use senvakara_app::monitoring::{HubOptions, HubState, HubStatus, Publish};

use super::super::wording::{plain, NAME_CAP};

/// The ways the intake is published, in the order of the dialog's choice.
pub(super) const PUBLISHES: [(Publish, &str); 4] = [
    (Publish::None, "My own proxy or tunnel"),
    (Publish::Caddy, "Caddy on the hub host"),
    (Publish::Nginx, "nginx on the hub host"),
    (Publish::Cloudflared, "Cloudflare Tunnel"),
];

/// Said under the list of checks or projects while no host is the hub.
pub(in crate::monitoring) const NO_HUB: &str =
    "No hub is set up. Choose the host that runs it on the Hub page.";

/// What removing the hub roles does, said before it happens.
pub(super) const REMOVE_KEEPS_DATA: &str =
    "This turns uptime checks and error intake off on the host and removes what the setup \
     added to its proxy. The agent stays, and so do the stored checks, results, issues and \
     source maps: setting the hub up again finds them.";

/// What forgetting the hub does.
pub(super) const FORGET_BODY: &str =
    "Senvakara forgets which host is the hub and the public address saved for it. Nothing on \
     the host is touched: its checks keep running and its intake keeps accepting events.";

/// What choosing another host does while one is the hub.
pub(super) const CHOOSE_BODY: &str =
    "Checks, projects and issues stay on the host that is the hub now and are not moved. \
     Senvakara shows the ones of the new host from here on.";

/// The tone and the word of the hub's state.
pub(super) fn state_word(state: HubState, checking: bool) -> (&'static str, &'static str) {
    if checking {
        return ("idle", "Checking");
    }
    match state {
        HubState::NotSetUp => ("idle", "Not set up"),
        HubState::NoAgent => ("attention", "No agent"),
        HubState::NoHubRoles => ("idle", "Hub roles are off"),
        HubState::Ready => ("live", "Ready"),
        HubState::Outdated => ("attention", "Agent outdated"),
        HubState::Unreachable => ("attention", "Unreachable"),
    }
}

/// "Roles: uptime checks and error intake  ·  agent 0.5.0"; empty when nothing answered.
pub(super) fn facts(status: &HubStatus) -> String {
    let mut parts = Vec::new();
    let roles = match (status.uptime, status.errors) {
        (true, true) => "Roles: uptime checks and error intake",
        (true, false) => "Role: uptime checks",
        (false, true) => "Role: error intake",
        (false, false) => "",
    };
    if !roles.is_empty() {
        parts.push(roles.to_string());
    }
    if let Some(version) = &status.version {
        parts.push(format!("agent {}", plain(version, NAME_CAP)));
    }
    parts.join("  ·  ")
}

/// The label of the setup button.
pub(super) fn setup_label(state: HubState) -> &'static str {
    match state {
        HubState::Ready | HubState::Outdated => "Change hub settings",
        _ => "Set up the hub",
    }
}

/// Why the setup cannot start; empty when it can.
pub(super) fn setup_reason(status: Option<&HubStatus>, busy: bool) -> &'static str {
    match status {
        None => "The hub's state is not known yet.",
        Some(status) if status.host_id.is_none() => "Choose the hub host first.",
        Some(status) if status.state == HubState::NoAgent => {
            "This host has no agent. Set up monitoring on it on the Hosts page first."
        }
        Some(_) if busy => "A run is under way on this host.",
        Some(_) => "",
    }
}

/// Why checks, projects and issues cannot be changed; empty when they can or when the
/// hub's state is not known yet.
pub(in crate::monitoring) fn write_reason(status: Option<&HubStatus>) -> &'static str {
    match status {
        Some(status) if status.host_id.is_none() => NO_HUB,
        Some(status) if !status.secret_saved => {
            "This app has no write secret for the hub's host, so it can only read. Set the \
             hub up again from this computer to change checks, projects and issues."
        }
        _ => "",
    }
}

/// The fields of the setup dialog, as text.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Fields {
    pub(super) uptime: bool,
    pub(super) errors: bool,
    pub(super) port: String,
    pub(super) publish: i32,
    pub(super) domain: String,
    pub(super) cert: String,
    pub(super) key: String,
    pub(super) bind: String,
    pub(super) proxies: String,
    pub(super) store_cap: String,
    pub(super) project_quota: String,
    pub(super) maps_cap: String,
}

/// The dialog's fields for `options`.
pub(super) fn fields_of(options: &HubOptions) -> Fields {
    let text = |value: &Option<String>| value.clone().unwrap_or_default();
    Fields {
        uptime: options.uptime_checks,
        errors: options.error_intake,
        port: options.intake_port.to_string(),
        publish: PUBLISHES
            .iter()
            .position(|(publish, _)| *publish == options.publish)
            .unwrap_or(0) as i32,
        domain: text(&options.domain),
        cert: text(&options.tls_certificate),
        key: text(&options.tls_certificate_key),
        bind: options.intake_bind.clone(),
        proxies: options.trusted_proxies.join(", "),
        store_cap: options.hub_store_cap_mb.to_string(),
        project_quota: options.errors_project_quota_mb.to_string(),
        maps_cap: options.sourcemaps_cap_mb.to_string(),
    }
}

fn whole<T: std::str::FromStr>(text: &str, what: &str) -> Result<T, String> {
    text.trim()
        .parse()
        .map_err(|_| format!("{what} needs a whole number."))
}

fn optional(text: &str) -> Option<String> {
    let text = text.trim();
    (!text.is_empty()).then(|| text.to_string())
}

/// The options the fields describe, or the sentence that says which field is wrong. The
/// backend checks the ranges and the names once more before anything runs.
pub(super) fn options_of(fields: &Fields) -> Result<HubOptions, String> {
    let publish = usize::try_from(fields.publish)
        .ok()
        .and_then(|index| PUBLISHES.get(index))
        .map_or(Publish::None, |(publish, _)| *publish);
    Ok(HubOptions {
        uptime_checks: fields.uptime,
        error_intake: fields.errors,
        intake_port: whole(&fields.port, "The intake port")?,
        publish,
        domain: optional(&fields.domain),
        tls_certificate: optional(&fields.cert),
        tls_certificate_key: optional(&fields.key),
        intake_bind: fields.bind.trim().to_string(),
        trusted_proxies: fields
            .proxies
            .split([',', ' ', '\n'])
            .filter_map(optional)
            .collect(),
        hub_store_cap_mb: whole(&fields.store_cap, "The store cap")?,
        errors_project_quota_mb: whole(&fields.project_quota, "The quota of a project")?,
        sourcemaps_cap_mb: whole(&fields.maps_cap, "The cap of source maps")?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn status(state: HubState) -> HubStatus {
        HubStatus {
            host_id: Some("h1".into()),
            host_name: Some("web-1".into()),
            state,
            roles: Vec::new(),
            uptime: true,
            errors: false,
            version: Some("0.5.0".into()),
            reachable: true,
            sentence: String::new(),
            public_url: None,
            options: None,
            secret_saved: true,
            checked_at_ms: 0,
        }
    }

    #[test]
    fn the_default_options_survive_the_dialog_unchanged() {
        let defaults = HubOptions::default();
        assert_eq!(options_of(&fields_of(&defaults)), Ok(defaults));
    }

    #[test]
    fn the_fields_of_a_published_hub_become_its_options() {
        let fields = Fields {
            port: " 9000 ".into(),
            publish: 2,
            domain: " hub.example.org ".into(),
            proxies: "10.0.0.1, 10.0.0.2\n10.0.0.3".into(),
            ..fields_of(&HubOptions::default())
        };
        let options = options_of(&fields).unwrap();
        assert_eq!(options.intake_port, 9000);
        assert_eq!(options.publish, Publish::Nginx);
        assert_eq!(options.domain.as_deref(), Some("hub.example.org"));
        assert_eq!(options.trusted_proxies.len(), 3);
        assert_eq!(options.tls_certificate, None);
    }

    #[test]
    fn a_field_that_is_not_a_number_names_itself() {
        let fields = Fields {
            store_cap: "lots".into(),
            ..fields_of(&HubOptions::default())
        };
        assert_eq!(
            options_of(&fields),
            Err("The store cap needs a whole number.".to_string())
        );
        let fields = Fields {
            port: "70000".into(),
            ..fields_of(&HubOptions::default())
        };
        assert!(options_of(&fields)
            .unwrap_err()
            .starts_with("The intake port"));
    }

    #[test]
    fn the_state_has_a_word_and_checking_wins() {
        assert_eq!(state_word(HubState::Ready, false), ("live", "Ready"));
        assert_eq!(state_word(HubState::Ready, true), ("idle", "Checking"));
        assert_eq!(state_word(HubState::NoAgent, false).0, "attention");
    }

    #[test]
    fn the_facts_name_the_roles_that_are_on_and_the_agent() {
        assert_eq!(
            facts(&status(HubState::Ready)),
            "Role: uptime checks  ·  agent 0.5.0"
        );
        let nothing = HubStatus {
            uptime: false,
            version: None,
            ..status(HubState::NoHubRoles)
        };
        assert_eq!(facts(&nothing), "");
    }

    #[test]
    fn the_setup_says_what_it_waits_for() {
        assert_eq!(setup_label(HubState::Ready), "Change hub settings");
        assert_eq!(setup_label(HubState::NoHubRoles), "Set up the hub");
        assert_eq!(setup_reason(Some(&status(HubState::Ready)), false), "");
        assert!(setup_reason(Some(&status(HubState::NoAgent)), false).contains("no agent"));
        assert!(setup_reason(Some(&status(HubState::Ready)), true).contains("run"));
        let unchosen = HubStatus {
            host_id: None,
            ..status(HubState::NotSetUp)
        };
        assert_eq!(
            setup_reason(Some(&unchosen), false),
            "Choose the hub host first."
        );
    }

    #[test]
    fn a_hub_without_a_saved_secret_can_only_be_read() {
        assert_eq!(write_reason(Some(&status(HubState::Ready))), "");
        let read_only = HubStatus {
            secret_saved: false,
            ..status(HubState::Ready)
        };
        assert!(write_reason(Some(&read_only)).contains("only read"));
        assert_eq!(write_reason(None), "");
    }

    #[test]
    fn without_a_hub_host_nothing_can_be_changed() {
        let unchosen = HubStatus {
            host_id: None,
            ..status(HubState::NotSetUp)
        };
        assert_eq!(write_reason(Some(&unchosen)), NO_HUB);
    }
}
