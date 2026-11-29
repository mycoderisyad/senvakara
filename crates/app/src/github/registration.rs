//! The registration of Senvakara's GitHub App (ADR-032, point 2): its client
//! ID, which the device flow needs, and its public slug, which names the page
//! where a user installs the App on repositories. Both are public
//! identifiers, not secrets; the device flow needs no client secret.

use senvakara_core::{CoreError, ErrorCode};
use std::sync::OnceLock;

/// The GitHub App's client ID (`Iv23li...`), compiled into the app.
///
/// After registering the GitHub App (github.com → Settings → Developer
/// settings → GitHub Apps → New GitHub App, with "Enable Device Flow"
/// ticked), paste the client ID from the App's "General" page here. While it
/// is empty, every sign-in entry point says sign-in is not set up and the
/// repository node needs a personal access token. To try a registered App
/// without a rebuild, set the environment variable
/// [`CLIENT_ID_ENV`] before starting the app.
pub const GITHUB_APP_CLIENT_ID: &str = "";

/// The GitHub App's public slug, the last part of
/// `https://github.com/apps/<slug>`. Paste it here with the client ID; while
/// it is empty the app offers no install link.
pub const GITHUB_APP_SLUG: &str = "";

/// Environment variable that overrides [`GITHUB_APP_CLIENT_ID`], read once.
pub const CLIENT_ID_ENV: &str = "SENVAKARA_GITHUB_CLIENT_ID";

/// The client ID to sign in with: the environment override when it is set
/// and not blank, else the compiled one; `None` when both are empty.
fn pick_client_id(compiled: &str, env: Option<String>) -> Option<String> {
    env.map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
        .or_else(|| Some(compiled.trim().to_string()).filter(|value| !value.is_empty()))
}

/// The client ID this build signs in with, or `None` when GitHub sign-in is
/// not set up. The environment is read on the first call only.
pub fn client_id() -> Option<&'static str> {
    static ID: OnceLock<Option<String>> = OnceLock::new();
    ID.get_or_init(|| pick_client_id(GITHUB_APP_CLIENT_ID, std::env::var(CLIENT_ID_ENV).ok()))
        .as_deref()
}

/// The error every sign-in entry point returns while [`client_id`] is
/// `None`.
pub(crate) fn not_set_up() -> CoreError {
    CoreError::new(
        ErrorCode::UnsupportedCapability,
        "GitHub sign-in is not set up in this build. Use a personal access token in the repository node instead.",
    )
}

/// [`client_id`], or the [`not_set_up`] error.
pub(crate) fn require_client_id() -> Result<&'static str, CoreError> {
    client_id().ok_or_else(not_set_up)
}

/// `https://github.com/apps/<slug>/installations/new` for a slug of
/// lower-case letters, digits and hyphens; `None` for an empty or odd slug.
fn install_url_for(slug: &str) -> Option<String> {
    let valid = !slug.is_empty()
        && slug.len() <= 100
        && slug
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
    valid.then(|| format!("https://github.com/apps/{slug}/installations/new"))
}

/// The page where the user installs the GitHub App on repositories, or
/// `None` while [`GITHUB_APP_SLUG`] is empty.
pub fn install_url() -> Option<String> {
    install_url_for(GITHUB_APP_SLUG)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_environment_wins_over_the_compiled_client_id_unless_blank() {
        assert_eq!(
            pick_client_id("Iv23compiled", Some(" Iv23env ".into())),
            Some("Iv23env".into())
        );
        assert_eq!(
            pick_client_id("Iv23compiled", Some("  ".into())),
            Some("Iv23compiled".into())
        );
        assert_eq!(
            pick_client_id("Iv23compiled", None),
            Some("Iv23compiled".into())
        );
    }

    #[test]
    fn an_empty_client_id_means_sign_in_is_not_set_up() {
        assert_eq!(pick_client_id("", None), None);
        assert_eq!(pick_client_id(" ", Some(String::new())), None);
        let error = not_set_up();
        assert_eq!(error.code, ErrorCode::UnsupportedCapability);
        assert!(error.message.contains("not set up in this build"));
        assert!(error.message.contains("personal access token"));
    }

    #[test]
    fn the_install_link_needs_a_plain_slug() {
        assert_eq!(
            install_url_for("senvakara-workflows"),
            Some("https://github.com/apps/senvakara-workflows/installations/new".into())
        );
        for slug in ["", "Upper", "a/b", "a b", "a?x=1"] {
            assert_eq!(install_url_for(slug), None, "{slug:?}");
        }
    }
}
