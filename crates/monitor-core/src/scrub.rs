//! Removal of private data from error events at intake (MON-IMPL-48).
//!
//! Runs on every accepted [`Event`] before anything is stored
//! (MONITORING.md §7, "Private data"). Removed:
//!
//! - client addresses: `user.ip_address`, and `request.env` entries and
//!   request headers whose name says address (`REMOTE_ADDR`,
//!   `X-Forwarded-For`, `Forwarded`, `X-Real-IP`, `CF-Connecting-IP`, `Via`
//!   and the like);
//! - values of headers, `env` entries, tags and object keys whose name is
//!   sensitive ([`is_sensitive_key`]): cookies, authorisation, tokens, keys,
//!   passwords, sessions, card numbers and the rest of the Sentry denylist;
//! - secrets recognised by shape in any text ([`scrub_text`]).
//!
//! This applies to the request (URL, query, headers, env, body), extra,
//! contexts, tags, user data, breadcrumb messages and data, exception values,
//! messages, frame variables and frame source lines. Request cookies are
//! never read in the first place (`envelope::event`).
//!
//! Kept on purpose: the user's id, name and e-mail (what the application
//! chose to send; they count affected users), `server_name`, file paths and
//! function names of frames (needed to read a trace), user agents, and IP
//! addresses inside free text, which no cheap rule tells from version numbers.

mod text;
mod tree;

pub use text::scrub_text;

use crate::envelope::Event;

/// What a removed value is replaced with, as the SDK documentation says.
pub const FILTERED: &str = "[Filtered]";

/// The Sentry SDK denylist (data-collection spec), matched as a substring
/// ignoring case, plus cookies and payment data.
const DENYLIST: &[&str] = &[
    "auth",
    "token",
    "secret",
    "password",
    "passwd",
    "passphrase",
    "pwd",
    "key",
    "jwt",
    "bearer",
    "sso",
    "saml",
    "csrf",
    "xsrf",
    "credentials",
    "session",
    "sid",
    "identity",
    "cookie",
    "credit",
    "cardnumber",
    "card_number",
    "cvv",
    "cvc",
    "iban",
];

/// Whether a field, header, parameter or tag name marks its value secret.
pub fn is_sensitive_key(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    DENYLIST.iter().any(|term| lower.contains(term))
}

/// Whether a header, `env` or object key names a client address.
pub fn is_address_key(name: &str) -> bool {
    let lower = name.to_ascii_lowercase().replace('_', "-");
    lower.contains("forwarded")
        || lower.ends_with("-ip")
        || lower.contains("-ip-")
        || lower.contains("client-ip")
        || lower.starts_with("remote-")
        || matches!(lower.as_str(), "via" | "http-via" | "ip" | "ip-address")
}

/// Removes private data from `event` in place; see the module docs.
pub fn scrub_event(event: &mut Event) {
    if let Some(user) = &mut event.user {
        user.ip_address = None;
        if let Some(data) = &mut user.data {
            tree::scrub_value(data);
        }
    }
    if let Some(request) = &mut event.request {
        scrub_option(&mut request.url);
        scrub_option(&mut request.query_string);
        scrub_pairs(&mut request.headers);
        scrub_pairs(&mut request.env);
        if let Some(data) = &mut request.data {
            tree::scrub_value(data);
        }
    }
    scrub_pairs(&mut event.tags);
    tree::scrub_map(&mut event.contexts);
    tree::scrub_map(&mut event.extra);
    if let Some(message) = &mut event.message {
        message.formatted = scrub_text(&message.formatted);
        scrub_option(&mut message.template);
    }
    for breadcrumb in &mut event.breadcrumbs {
        scrub_option(&mut breadcrumb.message);
        if let Some(data) = &mut breadcrumb.data {
            tree::scrub_value(data);
        }
    }
    let frames = event
        .exceptions
        .iter_mut()
        .flat_map(|exception| {
            scrub_option(&mut exception.value);
            exception.frames.iter_mut()
        })
        .chain(event.stacktrace.iter_mut());
    for frame in frames {
        scrub_option(&mut frame.context_line);
        for line in frame.pre_context.iter_mut().chain(&mut frame.post_context) {
            *line = scrub_text(line);
        }
        if let Some(vars) = &mut frame.vars {
            tree::scrub_value(vars);
        }
    }
}

fn scrub_option(text: &mut Option<String>) {
    if let Some(text) = text {
        *text = scrub_text(text);
    }
}

/// Drops address entries, filters sensitive ones, scrubs the other values.
fn scrub_pairs(pairs: &mut Vec<(String, String)>) {
    pairs.retain(|(name, _)| !is_address_key(name));
    for (name, value) in pairs.iter_mut() {
        *value = if is_sensitive_key(name) {
            FILTERED.to_owned()
        } else {
            scrub_text(value)
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_matched_as_parts_ignoring_case() {
        for name in [
            "Authorization",
            "X-Sentry-Auth",
            "Cookie",
            "Set-Cookie",
            "X-Api-Key",
            "password_confirmation",
            "PHPSESSID",
            "csrf_token",
            "credit_card",
        ] {
            assert!(is_sensitive_key(name), "{name}");
        }
        for name in ["user-agent", "accept", "host", "referer", "lineno", "url"] {
            assert!(!is_sensitive_key(name), "{name}");
        }
    }

    #[test]
    fn address_names_are_recognised_in_header_and_env_spelling() {
        for name in [
            "X-Forwarded-For",
            "Forwarded",
            "X-Real-IP",
            "CF-Connecting-IP",
            "True-Client-IP",
            "REMOTE_ADDR",
            "HTTP_X_FORWARDED_FOR",
            "Via",
            "ip_address",
        ] {
            assert!(is_address_key(name), "{name}");
        }
        for name in ["SERVER_NAME", "zip", "description", "accept"] {
            assert!(!is_address_key(name), "{name}");
        }
    }
}
