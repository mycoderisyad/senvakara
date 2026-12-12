//! What the UI shows for a host's agent: not installed, installed, outdated
//! or unreachable, with one sentence that names the next step.

use senvakara_monitor_core::protocol::{AgentInfo, Older, Role};
use serde::Serialize;

use super::client::AgentError;
use super::transport::{diagnose, Finding, Route};
use crate::monitoring::hub::text;

/// Where a host's agent stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentState {
    NotInstalled,
    /// It answers and is this app's version or newer.
    Installed,
    /// It answers, or refused the handshake, and is older than the agent
    /// this app ships: offer the update.
    Outdated,
    /// It cannot be reached now; the sentence says why.
    Unreachable,
}

/// A host's agent as the Set up monitoring screen and the host view show
/// it. Holds no secret.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AgentStatus {
    pub host_id: String,
    pub state: AgentState,
    /// The version that answered, or that answered last.
    pub version: Option<String>,
    /// The version this app ships (`agentbin::VERSION`).
    pub offered: String,
    /// One plain sentence with the next step.
    pub sentence: String,
    /// The agent's roles (`collector`, `hub_uptime`, `hub_errors`).
    pub roles: Vec<String>,
    /// Whether the write secret of this host is in Credential Manager, so
    /// rules can be pushed and alerts acknowledged on the host.
    pub secret_saved: bool,
    /// `socket` or `exec` while it answers.
    pub route: Option<String>,
    /// Rules the agent evaluates for this app (the desktop leaves them).
    pub rules_on_host: usize,
    /// Ids of rules the agent took but cannot feed: the desktop keeps them.
    pub rules_unsupported: Vec<String>,
    /// Why the rules could not be sent, when they could not.
    pub rules_note: Option<String>,
    pub checked_at_ms: i64,
}

/// `major.minor.patch` of a version text such as `0.5.0`, `v0.5.0` or
/// `senvakara-agent 0.5.0-rc1`; `None` when it has none.
pub(crate) fn parse_version(text: &str) -> Option<(u64, u64, u64)> {
    let word = text.split_whitespace().last()?.trim_start_matches('v');
    let core = word.split(['-', '+']).next()?;
    let mut parts = core.split('.').map(|p| p.parse::<u64>().ok());
    let version = (parts.next()??, parts.next()??, parts.next()??);
    parts.next().is_none().then_some(version)
}

/// Bytes of an agent's version text or HELLO name as the desktop shows
/// it.
const VERSION_TEXT: usize = 64;

/// The bare version of a version text (`0.5.0`), or the text itself on
/// one line, capped: it is the agent's word.
pub(crate) fn bare_version(text: &str) -> String {
    match parse_version(text) {
        Some((a, b, c)) => format!("{a}.{b}.{c}"),
        None => text::line(text.trim(), VERSION_TEXT),
    }
}

/// Whether `have` is older than `offered`; unknown versions are not.
pub(crate) fn is_older(have: &str, offered: &str) -> bool {
    matches!((parse_version(have), parse_version(offered)), (Some(a), Some(b)) if a < b)
}

/// The state while an agent answers.
pub(crate) fn answering(info: &AgentInfo, route: Route, offered: &str) -> (AgentState, String) {
    let version = bare_version(&info.version);
    let roles = if info.roles.contains(&Role::HubUptime) || info.roles.contains(&Role::HubErrors) {
        " as a hub"
    } else {
        ""
    };
    let via = match route {
        Route::Socket => "",
        Route::Exec => ", through its relay because sshd refuses socket forwarding",
    };
    if is_older(&version, offered) {
        (
            AgentState::Outdated,
            format!(
                "Agent {version} answers{roles}{via}; this app ships {offered}: run the update"
            ),
        )
    } else {
        (
            AgentState::Installed,
            format!("Agent {version} answers{roles}{via}"),
        )
    }
}

/// The state when nothing was dialled.
pub(crate) fn absent(finding: &Finding) -> AgentState {
    match finding {
        Finding::NotInstalled => AgentState::NotInstalled,
        _ => AgentState::Unreachable,
    }
}

/// The state and sentence after a handshake that failed. The words of a
/// non-agent answer over the relay say why there is no agent.
pub(crate) fn refused(error: &AgentError, route: Route) -> (AgentState, String) {
    match error {
        AgentError::NotAgent { said } | AgentError::Closed { said } if route == Route::Exec => {
            let finding = diagnose(said);
            (absent(&finding), finding.sentence())
        }
        AgentError::Mismatch {
            older: Some(Older::Agent),
            agent,
            ..
        } => (
            AgentState::Outdated,
            format!(
                "{} speaks an older protocol: run the update",
                text::line(agent, VERSION_TEXT)
            ),
        ),
        other => (AgentState::Unreachable, other.sentence()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use senvakara_monitor_core::protocol::{StoreInfo, VersionRange};

    #[test]
    fn versions_are_read_from_any_of_their_spellings() {
        assert_eq!(parse_version("0.5.0"), Some((0, 5, 0)));
        assert_eq!(parse_version("senvakara-agent 1.2.3"), Some((1, 2, 3)));
        assert_eq!(parse_version("v0.10.2-rc1"), Some((0, 10, 2)));
        assert_eq!(parse_version("0.5"), None);
        assert_eq!(parse_version("0.5.0.1"), None);
        assert_eq!(parse_version(""), None);
        assert!(is_older("0.4.9", "0.5.0"));
        assert!(is_older("0.9.0", "0.10.0"));
        assert!(!is_older("0.5.0", "0.5.0"));
        assert!(!is_older("0.6.0", "0.5.0"));
        assert!(!is_older("custom", "0.5.0"));
    }

    fn info(version: &str, roles: Vec<Role>) -> AgentInfo {
        AgentInfo {
            version: version.into(),
            protocol: VersionRange::new(1, 1),
            roles,
            uptime_secs: 1,
            sample_interval_secs: 15,
            store: StoreInfo {
                bytes: 0,
                cap_bytes: 0,
                series: 0,
            },
        }
    }

    #[test]
    fn an_older_agent_is_outdated_and_a_current_one_installed() {
        let (state, sentence) = answering(&info("0.4.0", vec![]), Route::Socket, "0.5.0");
        assert_eq!(state, AgentState::Outdated);
        assert!(sentence.contains("run the update"), "{sentence}");
        let (state, sentence) =
            answering(&info("0.5.0", vec![Role::HubUptime]), Route::Exec, "0.5.0");
        assert_eq!(state, AgentState::Installed);
        assert!(
            sentence.contains("hub") && sentence.contains("relay"),
            "{sentence}"
        );
    }

    #[test]
    fn a_refused_handshake_names_its_cause() {
        let said = |text: &str| AgentError::Closed { said: text.into() };
        let (state, _) = refused(&said("sh: 1: senvakara-agent: not found"), Route::Exec);
        assert_eq!(state, AgentState::NotInstalled);
        let (state, sentence) = refused(
            &said("query: cannot connect to /run/senvakara/agent.sock: Permission denied"),
            Route::Exec,
        );
        assert_eq!(state, AgentState::Unreachable);
        assert!(sentence.contains("sign in again"), "{sentence}");
        let mismatch = AgentError::Mismatch {
            agent: "senvakara-agent 0.1.0".into(),
            accepts: VersionRange::new(0, 0),
            older: Some(Older::Agent),
        };
        assert_eq!(refused(&mismatch, Route::Socket).0, AgentState::Outdated);
        let newer = AgentError::Mismatch {
            agent: "senvakara-agent 9.0.0".into(),
            accepts: VersionRange::new(9, 9),
            older: Some(Older::Desktop),
        };
        let (state, sentence) = refused(&newer, Route::Socket);
        assert_eq!(state, AgentState::Unreachable);
        assert!(sentence.contains("update Senvakara"), "{sentence}");
    }

    #[test]
    fn an_agent_text_reaches_the_screen_as_one_short_line() {
        let short = |text: &str, max: usize| {
            assert!(text.len() <= max, "{} bytes", text.len());
            assert!(!text.chars().any(char::is_control), "{text:?}");
        };
        let long = format!("1.0.0\n\u{1b}[31m{}", "x".repeat(10_000));
        short(&bare_version(&long), 64);
        short(
            &answering(&info(&long, vec![]), Route::Socket, "0.5.0").1,
            512,
        );
        let mismatch = AgentError::Mismatch {
            agent: long.clone(),
            accepts: VersionRange::new(0, 0),
            older: Some(Older::Agent),
        };
        short(&refused(&mismatch, Route::Socket).1, 512);
        short(&mismatch.sentence(), 512);
        let remote = AgentError::Remote {
            code: senvakara_monitor_core::protocol::ErrorCode::Internal,
            message: long,
        };
        short(&remote.sentence(), 512);
    }
}
