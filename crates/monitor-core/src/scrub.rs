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
//! contexts, tags, user data, transaction, logger, breadcrumb categories,
//! messages and data, exception values, messages, frame files (and the
//! debug images' files alike), frame variables and frame source lines, and,
//! through [`scrub_originals`] after symbolication, the original source
//! lines a map supplied. Request cookies are never read in the first place
//! (`envelope::event`).
//!
//! Kept on purpose: the user's id, name and e-mail (what the application
//! chose to send; they count affected users), `server_name`, function names
//! of frames and file paths without secrets in them (needed to read a
//! trace), user agents, and IP addresses inside free text, which no cheap
//! rule tells from version numbers.

mod text;
mod tree;

pub use text::scrub_text;

use crate::envelope::Event;
use crate::sourcemap::{DebugImage, DebugImages};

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

/// Whether a header, `env` or object key names a client address, in
/// header, `env`, snake or camel spelling (`ipAddress`, `clientIp`).
pub fn is_address_key(name: &str) -> bool {
    let mut lower = String::with_capacity(name.len() + 4);
    let mut previous = None;
    for c in name.chars() {
        // A word starts at a capital after a small letter or a digit.
        if c.is_ascii_uppercase()
            && previous.is_some_and(|p: char| p.is_ascii_lowercase() || p.is_ascii_digit())
        {
            lower.push('-');
        }
        lower.push(if c == '_' {
            '-'
        } else {
            c.to_ascii_lowercase()
        });
        previous = Some(c);
    }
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
    scrub_option(&mut event.transaction);
    scrub_option(&mut event.logger);
    if let Some(message) = &mut event.message {
        message.formatted = scrub_text(&message.formatted);
        scrub_option(&mut message.template);
    }
    for breadcrumb in &mut event.breadcrumbs {
        scrub_option(&mut breadcrumb.category);
        scrub_option(&mut breadcrumb.message);
        if let Some(data) = &mut breadcrumb.data {
            tree::scrub_value(data);
        }
    }
    // Frame files and image files are scrubbed alike, so an image still
    // names its frame.
    let images = event
        .debug_images
        .images()
        .iter()
        .map(|image| DebugImage {
            code_file: scrub_text(&image.code_file),
            debug_id: image.debug_id,
        })
        .collect();
    event.debug_images = DebugImages::new(images);
    let frames = event
        .exceptions
        .iter_mut()
        .flat_map(|exception| {
            scrub_option(&mut exception.value);
            exception.frames.iter_mut()
        })
        .chain(event.stacktrace.iter_mut());
    for frame in frames {
        scrub_option(&mut frame.abs_path);
        scrub_option(&mut frame.filename);
        scrub_option(&mut frame.context_line);
        for line in frame.pre_context.iter_mut().chain(&mut frame.post_context) {
            *line = scrub_text(line);
        }
        if let Some(vars) = &mut frame.vars {
            tree::scrub_value(vars);
        }
    }
    scrub_originals(event);
}

/// Scrubs what symbolication added to the frames ([`Frame::original`]):
/// the original file and source lines come from an uploaded map's
/// `sourcesContent`, which can hold secrets written into the code. Run
/// after `SymbolicatedEvent::apply_to`, since [`scrub_event`] runs before
/// symbolication.
///
/// [`Frame::original`]: crate::envelope::Frame::original
pub fn scrub_originals(event: &mut Event) {
    let frames = event
        .exceptions
        .iter_mut()
        .flat_map(|exception| exception.frames.iter_mut())
        .chain(event.stacktrace.iter_mut());
    for original in frames.filter_map(|frame| frame.original.as_deref_mut()) {
        scrub_option(&mut original.source);
        scrub_option(&mut original.context_line);
        for line in original
            .pre_context
            .iter_mut()
            .chain(&mut original.post_context)
        {
            *line = scrub_text(line);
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
    use serde_json::json;

    use super::*;
    use crate::envelope::normalize_event;
    use crate::sourcemap::Original;

    #[test]
    fn frame_urls_names_categories_and_original_lines_are_scrubbed_too() {
        let url = "https://cdn.example/app.js?token=abc123secret";
        let body = json!({
            "transaction": "/reset?token=abc123secret",
            "logger": "auth api_key=abc123secret",
            "breadcrumbs": {"values": [{"category": "fetch password=hunter2"}]},
            "exception": {"values": [{"type": "E", "value": "x", "stacktrace": {"frames": [
                {"abs_path": url, "filename": "app.js?token=abc123secret",
                 "lineno": 1, "colno": 1}
            ]}}]},
            "debug_meta": {"images": [{"type": "sourcemap", "code_file": url,
                                       "debug_id": "6b1c3f0e-2a7d-4c1e-9f8a-0d5e4b3a2c19"}]},
            "contexts": {"client": {"clientIp": "198.51.100.4", "ipAddress": "198.51.100.5",
                                    "remoteAddr": "198.51.100.6"}}
        });
        let mut event = normalize_event(&serde_json::to_vec(&body).unwrap(), None).unwrap();
        event.exceptions[0].frames[0].original = Some(Box::new(Original {
            source: Some("webpack://shop/src/api.js".into()),
            lineno: 1,
            colno: 1,
            name: None,
            context_line: Some("const password = 'hunter2';".into()),
            pre_context: vec!["// token: abc123secret".into()],
            post_context: vec!["fetch('https://u:hunter2@api.example/')".into()],
            in_app: true,
        }));
        scrub_event(&mut event);
        let text = serde_json::to_string(&event).unwrap();
        for secret in ["abc123secret", "hunter2", "198.51.100."] {
            assert!(!text.contains(secret), "{secret}: {text}");
        }
        let frame = &event.exceptions[0].frames[0];
        assert!(
            event.debug_images.for_frame(frame).is_some(),
            "the image still names the frame"
        );
    }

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
            "ipAddress",
            "clientIp",
            "remoteAddr",
            "xForwardedFor",
        ] {
            assert!(is_address_key(name), "{name}");
        }
        for name in ["SERVER_NAME", "zip", "description", "accept"] {
            assert!(!is_address_key(name), "{name}");
        }
    }
}
