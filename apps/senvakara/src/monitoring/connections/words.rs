//! Words of the Connections page: how a connection stands, what a token check found, and why
//! a form cannot be sent. Pure, so they are tested without a window.

use senvakara_app::monitoring::{CheckOutcome, ConnectionState, ConnectionView};

use crate::MonConnection;

use super::super::wording::{plain, sentence, NAME_CAP};

/// The longest name of a connection.
const LONGEST: usize = 60;
/// The longest scope (a team, account or project id) shown or sent.
pub(super) const SCOPE_CAP: usize = 120;
/// The longest stored time of a check that is shown.
const TIME_CAP: usize = 40;

/// The shape and the word of a connection's state.
pub(super) fn state_word(state: &ConnectionState) -> (&'static str, &'static str) {
    match state {
        ConnectionState::Ok => ("live", "Connected"),
        ConnectionState::Unchecked => ("idle", "Not checked"),
        ConnectionState::ConnectAgain => ("attention", "Connect again"),
        ConnectionState::MissingPermission { .. } => ("attention", "Missing permission"),
        ConnectionState::Unreachable => ("idle", "Not reached"),
    }
}

/// When the connection was last checked, as the store wrote it.
pub(super) fn checked_text(checked_at: Option<&str>) -> String {
    match checked_at.map(|at| plain(at, TIME_CAP)) {
        Some(at) if !at.is_empty() => format!("Last checked {at}"),
        _ => "Not checked yet".to_string(),
    }
}

/// One card of the page. `busy` marks the connection being checked.
pub(super) fn row(connection: &ConnectionView, busy: bool) -> MonConnection {
    let (tone, state) = state_word(&connection.state);
    let scope = connection
        .scope
        .as_deref()
        .map(|scope| plain(scope, SCOPE_CAP))
        .filter(|scope| !scope.is_empty())
        .map_or_else(String::new, |scope| format!("Scope {scope}"));
    MonConnection {
        id: connection.id.as_str().into(),
        name: plain(&connection.name, NAME_CAP).into(),
        provider: connection.provider.label().into(),
        scope: scope.into(),
        tone: tone.into(),
        state: state.into(),
        sentence: sentence(&connection.sentence).into(),
        checked: checked_text(connection.checked_at.as_deref()).into(),
        busy,
    }
}

/// Why `name` cannot be the name of a connection, or `None` when it can. `others` are the
/// names it must differ from, so two cards are never told apart by their provider alone.
pub(super) fn name_problem(name: &str, others: &[String]) -> Option<String> {
    let name = name.trim();
    if name.is_empty() {
        return Some("Give the connection a name, such as the team or account it is for.".into());
    }
    if name.chars().any(char::is_control) {
        return Some("Use a name of one line, without tabs or other control characters.".into());
    }
    let length = name.chars().count();
    if length > LONGEST {
        return Some(format!(
            "Shorten the name to {LONGEST} characters or fewer; it has {length}."
        ));
    }
    let lowered = name.to_lowercase();
    others
        .iter()
        .find(|other| other.trim().to_lowercase() == lowered)
        .map(|other| {
            format!("Another connection is already called {other}. Pick a different name.")
        })
}

/// The scope as it is sent: trimmed, and none when the field is empty.
pub(super) fn scope_of(text: &str) -> Option<String> {
    let scope = text.trim();
    (!scope.is_empty()).then(|| scope.to_string())
}

/// Why the scope cannot be sent, or `None` when it can.
pub(super) fn scope_problem(text: &str) -> Option<String> {
    let scope = text.trim();
    if scope.chars().count() > SCOPE_CAP {
        return Some(format!(
            "The scope is an id of at most {SCOPE_CAP} characters. Paste the id alone."
        ));
    }
    if scope.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Some("The scope is one id without spaces. Paste the id alone.".into());
    }
    None
}

/// Why the token field cannot be checked, or `None` when it can. The text itself is never
/// part of the answer.
pub(super) fn token_problem(token: &str) -> Option<String> {
    let token = token.trim();
    if token.is_empty() {
        return Some("Paste the token first.".into());
    }
    if token.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Some(
            "A token is one word without spaces or line breaks. Copy it again from the \
             provider's page."
                .into(),
        );
    }
    None
}

/// What a check found: whether the token may be saved, how the notice is drawn ("ok",
/// "warning", "refused") and its sentence.
pub(super) fn check_view(outcome: &CheckOutcome) -> (bool, &'static str, String) {
    match outcome {
        CheckOutcome::Accepted {
            missing, sentence, ..
        } => {
            let tone = if missing.is_empty() { "ok" } else { "warning" };
            (true, tone, self::sentence(sentence))
        }
        CheckOutcome::ConnectAgain { sentence } | CheckOutcome::Refused { sentence } => {
            (false, "refused", self::sentence(sentence))
        }
    }
}

/// What removing a connection does, said before it happens.
pub(super) fn remove_body(provider: &str) -> String {
    format!(
        "This deletes the token from Credential Manager and removes the connection. Components \
         that use it stay in their apps and say \"not connected\" until another {provider} \
         connection is linked. Nothing at {provider} is changed; revoke the token there if it \
         is no longer needed."
    )
}

#[cfg(test)]
mod tests {
    use senvakara_app::monitoring::ProviderKind;

    use super::*;

    fn connection(state: ConnectionState) -> ConnectionView {
        ConnectionView {
            id: "c1".into(),
            provider: ProviderKind::Cloudflare,
            name: "Work\u{7} account".into(),
            scope: Some("acc_123".into()),
            created_at: "2026-12-11 10:00:00".into(),
            checked_at: Some("2026-12-11 14:05:00".into()),
            state,
            sentence: "The token works".into(),
        }
    }

    #[test]
    fn every_state_has_a_word_and_a_shape_of_its_own_kind() {
        assert_eq!(state_word(&ConnectionState::Ok), ("live", "Connected"));
        assert_eq!(
            state_word(&ConnectionState::ConnectAgain),
            ("attention", "Connect again")
        );
        assert_eq!(
            state_word(&ConnectionState::MissingPermission {
                missing: vec!["Zone Read".into()]
            }),
            ("attention", "Missing permission")
        );
        assert_eq!(
            state_word(&ConnectionState::Unreachable),
            ("idle", "Not reached")
        );
        assert_eq!(
            state_word(&ConnectionState::Unchecked),
            ("idle", "Not checked")
        );
    }

    #[test]
    fn a_card_shows_plain_text_the_scope_and_the_last_check() {
        let card = row(&connection(ConnectionState::Ok), true);
        assert_eq!(card.name, "Work  account");
        assert_eq!(card.provider, "Cloudflare");
        assert_eq!(card.scope, "Scope acc_123");
        assert_eq!(card.sentence, "The token works.");
        assert_eq!(card.checked, "Last checked 2026-12-11 14:05:00");
        assert!(card.busy);
    }

    #[test]
    fn a_connection_that_was_never_checked_says_so_and_has_no_scope_word() {
        let mut never = connection(ConnectionState::Unchecked);
        never.checked_at = None;
        never.scope = None;
        let card = row(&never, false);
        assert_eq!(card.checked, "Not checked yet");
        assert_eq!(card.scope, "");
    }

    #[test]
    fn a_name_must_be_there_short_and_new() {
        let others = vec!["Work".to_string()];
        assert_eq!(name_problem("Personal", &others), None);
        assert!(name_problem("  ", &others).unwrap().contains("Give the"));
        assert!(name_problem("work", &others)
            .unwrap()
            .contains("already called Work"));
        assert!(name_problem(&"x".repeat(61), &others)
            .unwrap()
            .contains("it has 61"));
        assert!(name_problem("a\tb", &others).unwrap().contains("one line"));
    }

    #[test]
    fn an_empty_scope_is_no_scope_and_a_scope_is_one_id() {
        assert_eq!(scope_of("   "), None);
        assert_eq!(scope_of(" team_1 "), Some("team_1".to_string()));
        assert_eq!(scope_problem(" team_1 "), None);
        assert!(scope_problem("team 1").unwrap().contains("without spaces"));
        assert!(scope_problem(&"x".repeat(121))
            .unwrap()
            .contains("at most 120"));
    }

    #[test]
    fn a_token_problem_never_repeats_the_token() {
        assert_eq!(token_problem("  "), Some("Paste the token first.".into()));
        let problem = token_problem("secret one").unwrap();
        assert!(!problem.contains("secret"));
        assert_eq!(token_problem(" tok_abc\n"), None, "the ends are trimmed");
    }

    #[test]
    fn only_an_accepted_token_may_be_saved_and_a_missing_permission_warns() {
        let accepted = CheckOutcome::Accepted {
            owner: "acme".into(),
            expires_at_ms: None,
            missing: Vec::new(),
            sentence: "The token works for acme.".into(),
        };
        assert_eq!(
            check_view(&accepted),
            (true, "ok", "The token works for acme.".to_string())
        );
        let lacking = CheckOutcome::Accepted {
            owner: "acme".into(),
            expires_at_ms: None,
            missing: vec!["Zone Read".into()],
            sentence: "The token works for acme. It lacks Zone Read".into(),
        };
        let (saved, tone, text) = check_view(&lacking);
        assert!(saved);
        assert_eq!(tone, "warning");
        assert!(text.ends_with("Zone Read."));
        let refused = CheckOutcome::ConnectAgain {
            sentence: "The provider does not accept this token.".into(),
        };
        assert!(!check_view(&refused).0);
        assert_eq!(check_view(&refused).1, "refused");
    }

    #[test]
    fn removing_says_what_goes_and_that_the_provider_is_not_touched() {
        let body = remove_body("Vercel");
        assert!(body.contains("deletes the token from Credential Manager"));
        assert!(body.contains("Nothing at Vercel is changed"));
    }
}
