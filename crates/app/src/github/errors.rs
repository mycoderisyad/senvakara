//! GitHub's answers as sentences the user can act on. The wording depends on
//! where the token came from: a signed-in account is told to sign in again or
//! to install the GitHub App, a personal access token to be replaced.

use super::TokenKind;
use senvakara_adapters_github::Error as GhError;
use senvakara_core::{CoreError, ErrorCode};

/// Where the user signs in again, named in every "sign in again" sentence.
const SIGN_IN_AGAIN: &str = "Sign in to GitHub again (Repository section of the node).";

/// A GitHub error as a `CoreError` whose message says what happened and what
/// to do. `secret` (the token, refresh token or nothing) is blanked out of
/// the message as a last guard: the client already keeps it out of every
/// error.
pub(crate) fn github_err(error: GhError, kind: TokenKind, secret: &str) -> CoreError {
    let account = kind == TokenKind::Account;
    let (code, message) = match error {
        GhError::Invalid(text) => (ErrorCode::InvalidInput, text),
        GhError::Unauthorized if account => (
            ErrorCode::Unauthenticated,
            format!("The GitHub sign-in has ended: it expired or was revoked on GitHub. {SIGN_IN_AGAIN}"),
        ),
        GhError::Unauthorized => (
            ErrorCode::Unauthenticated,
            "GitHub refused the personal access token: it is wrong, expired or revoked. Create a new token and store it in the GitHub repository node.".into(),
        ),
        GhError::NotFound if account => (
            ErrorCode::InvalidInput,
            "GitHub found no such repository or branch, or the GitHub App is not installed on it. Check the repository and branch of the GitHub repository node, and install the GitHub App on that repository.".into(),
        ),
        GhError::NotFound => (
            ErrorCode::InvalidInput,
            "GitHub found no such repository or branch, or the token has no access to it. Check the repository and branch of the GitHub repository node and that the token may read that repository.".into(),
        ),
        GhError::Forbidden(text) if account => (
            ErrorCode::Unauthorized,
            format!("GitHub refused the request because the GitHub App lacks a permission here ({text}). Accept the App's requested permissions on GitHub and check that it is installed on this repository."),
        ),
        GhError::Forbidden(text) => (
            ErrorCode::Unauthorized,
            format!("GitHub refused the request because the token lacks a permission ({text}). Add the permission to the token on GitHub, or create a new token and store it in the GitHub repository node."),
        ),
        GhError::Rejected(text) => (
            ErrorCode::InvalidInput,
            format!("GitHub rejected the request ({text}), so nothing was changed on GitHub. Fix what it names and run again."),
        ),
        GhError::RateLimited { retry_after_secs } => (
            ErrorCode::Unauthorized,
            format!(
                "GitHub asked to wait {} before the next request (rate limit), so nothing was sent again. Try again after that.",
                wait_text(retry_after_secs)
            ),
        ),
        GhError::CodeExpired => (
            ErrorCode::Unauthenticated,
            "The sign-in code has expired or is no longer valid. Start the GitHub sign-in again.".into(),
        ),
        GhError::AccessDenied => (
            ErrorCode::Unauthenticated,
            "The GitHub sign-in was refused on GitHub. Start it again and choose Authorize to connect the account.".into(),
        ),
        GhError::DeviceFlowDisabled => (
            ErrorCode::UnsupportedCapability,
            "GitHub sign-in is not available: the GitHub App does not allow the device flow. Use a personal access token in the repository node instead.".into(),
        ),
        GhError::BadClientId => (
            ErrorCode::UnsupportedCapability,
            "GitHub sign-in is not available: GitHub does not know the GitHub App client ID of this build. Use a personal access token in the repository node instead.".into(),
        ),
        GhError::SignInAgain(word) => (
            ErrorCode::Unauthenticated,
            format!("The GitHub sign-in has ended and GitHub will not renew it ({word}). {SIGN_IN_AGAIN}"),
        ),
        GhError::Network(text) => (
            ErrorCode::HostOffline,
            format!("Could not reach GitHub ({text}). Check this PC's internet connection and try again."),
        ),
        GhError::Unexpected { status, message } => (
            ErrorCode::InternalError,
            format!("GitHub answered with the unexpected status {status} ({message}). Try again later."),
        ),
    };
    let message = if secret.is_empty() {
        message
    } else {
        message.replace(secret, "[secret]")
    };
    crate::logging::warn(&format!("github: {code:?}: {message}"));
    CoreError::new(code, message)
}

/// Whether a sign-in that failed this way is over, so its pending code is
/// dropped; other failures (network, rate limit) may pass on the next poll.
pub(crate) fn ends_signin(error: &GhError) -> bool {
    matches!(
        error,
        GhError::Invalid(_)
            | GhError::CodeExpired
            | GhError::AccessDenied
            | GhError::DeviceFlowDisabled
            | GhError::BadClientId
            | GhError::SignInAgain(_)
    )
}

/// A wait in words: seconds below two minutes, whole minutes above.
fn wait_text(secs: u64) -> String {
    match secs {
        0 | 1 => "1 second".into(),
        2..=119 => format!("{secs} seconds"),
        _ => format!("{} minutes", secs.div_ceil(60)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TOKEN: &str = "github_pat_11ABCDEFG0123456789_secretpart";

    fn every_error() -> Vec<GhError> {
        vec![
            GhError::Invalid(format!("The saved GitHub token {TOKEN} is odd.")),
            GhError::Unauthorized,
            GhError::NotFound,
            GhError::Forbidden(format!("Resource not accessible by {TOKEN}")),
            GhError::Rejected("key is already in use".into()),
            GhError::RateLimited {
                retry_after_secs: 300,
            },
            GhError::CodeExpired,
            GhError::AccessDenied,
            GhError::DeviceFlowDisabled,
            GhError::BadClientId,
            GhError::SignInAgain(format!("bad_refresh_token {TOKEN}")),
            GhError::Network(format!("connection reset while sending {TOKEN}")),
            GhError::Unexpected {
                status: 500,
                message: TOKEN.into(),
            },
        ]
    }

    #[test]
    fn every_github_error_becomes_a_sentence_without_the_token() {
        for kind in [TokenKind::Account, TokenKind::Personal] {
            for error in every_error() {
                let core = github_err(error.clone(), kind, TOKEN);
                assert!(!core.message.contains(TOKEN), "{error:?}: {}", core.message);
                assert!(core.message.ends_with('.'), "{}", core.message);
                assert!(core.message.chars().next().unwrap().is_uppercase());
            }
        }
    }

    #[test]
    fn each_github_error_names_what_to_do_next() {
        let text = |error| github_err(error, TokenKind::Personal, TOKEN).message;
        assert!(text(GhError::Unauthorized).contains("Create a new token and store it"));
        assert!(text(GhError::NotFound).contains("no access to it"));
        assert!(text(GhError::Forbidden("Resource not accessible".into()))
            .contains("lacks a permission (Resource not accessible)"));
        assert!(text(GhError::RateLimited {
            retry_after_secs: 300
        })
        .contains("wait 5 minutes"));
        assert!(text(GhError::Network("dns failed".into())).contains("GitHub (dns failed)"));
        assert!(text(GhError::CodeExpired).contains("Start the GitHub sign-in again"));
        assert!(text(GhError::DeviceFlowDisabled).contains("personal access token"));
        assert_eq!(
            github_err(GhError::Unauthorized, TokenKind::Personal, TOKEN).code,
            ErrorCode::Unauthenticated
        );
        assert_eq!(
            github_err(GhError::Network("x".into()), TokenKind::Personal, TOKEN).code,
            ErrorCode::HostOffline
        );
        assert_eq!(
            github_err(GhError::BadClientId, TokenKind::Account, "").code,
            ErrorCode::UnsupportedCapability
        );
    }

    #[test]
    fn an_account_is_told_to_sign_in_again_or_install_the_app() {
        let text = |error| github_err(error, TokenKind::Account, "").message;
        assert!(text(GhError::Unauthorized).contains("Sign in to GitHub again"));
        assert!(!text(GhError::Unauthorized).contains("Create a new token"));
        assert!(text(GhError::SignInAgain("bad_refresh_token".into()))
            .contains("(bad_refresh_token). Sign in to GitHub again"));
        assert!(text(GhError::NotFound).contains("install the GitHub App"));
        assert!(text(GhError::Forbidden("x".into())).contains("GitHub App lacks a permission"));
    }

    #[test]
    fn only_final_answers_end_a_sign_in() {
        assert!(ends_signin(&GhError::CodeExpired));
        assert!(ends_signin(&GhError::AccessDenied));
        assert!(ends_signin(&GhError::BadClientId));
        assert!(!ends_signin(&GhError::Network("reset".into())));
        assert!(!ends_signin(&GhError::RateLimited {
            retry_after_secs: 5
        }));
    }

    #[test]
    fn waits_read_as_seconds_then_whole_minutes() {
        assert_eq!(wait_text(1), "1 second");
        assert_eq!(wait_text(45), "45 seconds");
        assert_eq!(wait_text(120), "2 minutes");
        assert_eq!(wait_text(121), "3 minutes");
    }
}
