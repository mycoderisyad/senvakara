//! Parameter values: checked against the module's schema, then handed to a
//! script as `export SV_<NAME>='…'` lines. No template engine: values never
//! become script text, only single-quoted shell words.

mod git;

use crate::module::{ParamKind, ParamSpec};
use serde_json::Value;
use std::collections::BTreeMap;

const DEFAULT_TEXT_LEN: usize = 256;
const DEFAULT_MULTILINE_LEN: usize = 4096;
const MAX_PATH_LEN: usize = 4096;

/// A checked value, ready for a script or an executor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParamValue {
    Text(String),
    Int(i64),
    Bool(bool),
    /// Credential Manager reference; the app resolves it right before a run.
    SecretRef(String),
}

/// Checks every parameter of a node against its specs: unknown names are
/// refused, missing ones take the default, required ones must be present.
/// Returns the values by name, or the first problem as a sentence.
pub fn check_params(
    specs: &[ParamSpec],
    given: &BTreeMap<String, Value>,
) -> Result<BTreeMap<String, ParamValue>, String> {
    if let Some(unknown) = given.keys().find(|k| !specs.iter().any(|s| &s.name == *k)) {
        return Err(format!("unknown setting `{unknown}`"));
    }
    let mut out = BTreeMap::new();
    for spec in specs {
        let value = given
            .get(&spec.name)
            .filter(|v| !is_blank(v))
            .or(spec.default.as_ref());
        match value {
            Some(v) => {
                out.insert(spec.name.clone(), check_one(spec, v)?);
            }
            None if spec.required => return Err(format!("{} is required", spec.label)),
            None => {}
        }
    }
    Ok(out)
}

fn is_blank(v: &Value) -> bool {
    v.is_null() || v.as_str().is_some_and(|s| s.trim().is_empty())
}

fn text<'a>(spec: &ParamSpec, v: &'a Value) -> Result<&'a str, String> {
    v.as_str()
        .ok_or_else(|| format!("{} must be text", spec.label))
}

fn single_line(spec: &ParamSpec, s: &str, max: usize) -> Result<(), String> {
    if s.contains(['\n', '\r', '\0']) {
        return Err(format!("{} must be one line", spec.label));
    }
    if s.len() > max {
        return Err(format!("{} is longer than {max} characters", spec.label));
    }
    Ok(())
}

fn check_one(spec: &ParamSpec, v: &Value) -> Result<ParamValue, String> {
    let label = &spec.label;
    match spec.kind {
        ParamKind::Text => {
            let s = text(spec, v)?.trim();
            single_line(spec, s, spec.max_len.unwrap_or(DEFAULT_TEXT_LEN))?;
            Ok(ParamValue::Text(s.into()))
        }
        ParamKind::Multiline => {
            let s = text(spec, v)?;
            let max = spec.max_len.unwrap_or(DEFAULT_MULTILINE_LEN);
            if s.contains('\0') || s.len() > max {
                return Err(format!("{label} is longer than {max} characters"));
            }
            Ok(ParamValue::Text(s.replace("\r\n", "\n")))
        }
        ParamKind::Int | ParamKind::Port => {
            let n = v
                .as_i64()
                .or_else(|| v.as_str().and_then(|s| s.trim().parse().ok()))
                .ok_or_else(|| format!("{label} must be a whole number"))?;
            let (min, max) = match spec.kind {
                ParamKind::Port => (1, 65535),
                _ => (spec.min.unwrap_or(i64::MIN), spec.max.unwrap_or(i64::MAX)),
            };
            if !(min..=max).contains(&n) {
                return Err(format!("{label} must be between {min} and {max}"));
            }
            Ok(ParamValue::Int(n))
        }
        ParamKind::Bool => v
            .as_bool()
            .map(ParamValue::Bool)
            .ok_or_else(|| format!("{label} must be on or off")),
        ParamKind::Choice => {
            let s = text(spec, v)?.trim();
            if spec.options.iter().any(|o| o == s) {
                Ok(ParamValue::Text(s.into()))
            } else {
                Err(format!(
                    "{label} must be one of: {}",
                    spec.options.join(", ")
                ))
            }
        }
        ParamKind::Path => {
            let s = text(spec, v)?.trim();
            single_line(spec, s, MAX_PATH_LEN)?;
            if let Some(suffix) = &spec.suffix {
                if !s
                    .to_ascii_lowercase()
                    .ends_with(&suffix.to_ascii_lowercase())
                {
                    return Err(format!("{label} must point to a {suffix} file"));
                }
            }
            Ok(ParamValue::Text(s.into()))
        }
        ParamKind::Package => {
            let s = text(spec, v)?.trim();
            if valid_package(s) {
                Ok(ParamValue::Text(s.into()))
            } else {
                Err(format!(
                    "{label} is not a valid package name (for example com.example.app)"
                ))
            }
        }
        ParamKind::UnixUser => {
            let s = text(spec, v)?.trim();
            let ok = s.len() <= 32
                && s.chars()
                    .next()
                    .is_some_and(|c| c.is_ascii_lowercase() || c == '_')
                && s.chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-');
            if ok {
                Ok(ParamValue::Text(s.into()))
            } else {
                Err(format!(
                    "{label} must be a Linux user name (lowercase letters, digits, - and _)"
                ))
            }
        }
        ParamKind::Hostname => {
            let s = text(spec, v)?.trim();
            let ok = !s.is_empty()
                && s.len() <= 253
                && s.split('.').all(|label| {
                    !label.is_empty()
                        && label.len() <= 63
                        && !label.starts_with('-')
                        && !label.ends_with('-')
                        && label.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
                });
            if ok {
                Ok(ParamValue::Text(s.to_ascii_lowercase()))
            } else {
                Err(format!(
                    "{label} must be a host name such as app.example.com"
                ))
            }
        }
        ParamKind::SshPublicKey => {
            let s = text(spec, v)?.trim();
            ssh_public_key(s)
                .map(ParamValue::Text)
                .ok_or_else(|| {
                    format!(
                        "{label} must be one OpenSSH public key line, such as ssh-ed25519 AAAA... you@pc"
                    )
                })
        }
        ParamKind::PortList => {
            let s = text(spec, v)?.trim();
            port_list(s).map(ParamValue::Text).ok_or_else(|| {
                format!(
                    "{label} must list up to {MAX_PORTS} ports such as 80/tcp, 443/tcp or 51820/udp"
                )
            })
        }
        ParamKind::Url => {
            let s = text(spec, v)?.trim();
            web_url(s).map(ParamValue::Text).ok_or_else(|| {
                format!(
                    "{label} must be an http:// or https:// address such as https://app.example.com/health, without a user name or password"
                )
            })
        }
        ParamKind::SystemdUnit => {
            let s = text(spec, v)?.trim();
            let ok = s.len() <= 256
                && s.chars().next().is_some_and(|c| c.is_ascii_alphanumeric())
                && s.chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, ':' | '_' | '.' | '@' | '-'));
            if ok {
                Ok(ParamValue::Text(s.into()))
            } else {
                Err(format!(
                    "{label} must be a systemd unit name such as nginx.service"
                ))
            }
        }
        ParamKind::ContainerName => {
            let s = text(spec, v)?.trim();
            // Docker's own rule for names: [a-zA-Z0-9][a-zA-Z0-9_.-]+; an id fits it too.
            let ok = (2..=128).contains(&s.len())
                && s.chars().next().is_some_and(|c| c.is_ascii_alphanumeric())
                && s.chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'));
            if ok {
                Ok(ParamValue::Text(s.into()))
            } else {
                Err(format!(
                    "{label} must be a Docker container name such as sv-adminer-adminer-1"
                ))
            }
        }
        ParamKind::HostPath => {
            let s = text(spec, v)?.trim();
            single_line(spec, s, MAX_PATH_LEN)?;
            if s.starts_with('/') {
                Ok(ParamValue::Text(s.into()))
            } else {
                Err(format!(
                    "{label} must be a full path on the host, starting with / (for example /var/lib)"
                ))
            }
        }
        ParamKind::GithubRepo => {
            let s = text(spec, v)?.trim();
            git::github_repo(label, s)?;
            Ok(ParamValue::Text(s.into()))
        }
        ParamKind::GitBranch => {
            let s = text(spec, v)?.trim();
            git::git_branch(label, s)?;
            Ok(ParamValue::Text(s.into()))
        }
        ParamKind::HostNode => {
            let s = text(spec, v)?.trim();
            if crate::graph::valid_id(s) {
                Ok(ParamValue::Text(s.into()))
            } else {
                Err(format!("{label} must name a host node of this workflow"))
            }
        }
        ParamKind::Secret => {
            let s = text(spec, v)?.trim();
            if s.starts_with("secret-") && single_line(spec, s, 128).is_ok() {
                Ok(ParamValue::SecretRef(s.into()))
            } else {
                Err(format!(
                    "{label} must be stored in Credential Manager first"
                ))
            }
        }
    }
}

/// Key types `authorized_keys` takes on Debian 12+ and Ubuntu 22.04+.
const KEY_TYPES: [&str; 6] = [
    "ssh-ed25519",
    "ssh-rsa",
    "ecdsa-sha2-nistp256",
    "ecdsa-sha2-nistp384",
    "ecdsa-sha2-nistp521",
    "sk-ssh-ed25519@openssh.com",
];
const MAX_KEY_LEN: usize = 16 * 1024;
const MAX_PORTS: usize = 32;

/// One public key line, normalised to single spaces; `None` when it is not
/// one. Options before the key type (`from="..."`) are refused: the module
/// writes plain keys only. The host checks the key again with ssh-keygen.
fn ssh_public_key(s: &str) -> Option<String> {
    if s.len() > MAX_KEY_LEN || s.contains(['\n', '\r', '\0']) {
        return None;
    }
    let mut words = s.split_whitespace();
    let kind = words.next()?;
    let body = words.next()?;
    let comment: Vec<&str> = words.collect();
    let body_ok = body.len() >= 32
        && body
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '/' | '='));
    let sk_ecdsa = kind == "sk-ecdsa-sha2-nistp256@openssh.com";
    if !(KEY_TYPES.contains(&kind) || sk_ecdsa) || !body_ok {
        return None;
    }
    let mut out = format!("{kind} {body}");
    if !comment.is_empty() {
        out.push(' ');
        out.push_str(&comment.join(" "));
    }
    Some(out)
}

/// `80/tcp, 443 51820/udp` → `80/tcp 443 51820/udp`; `None` when an entry is
/// not a port with an optional `/tcp` or `/udp`. An empty list is fine.
fn port_list(s: &str) -> Option<String> {
    let entries: Vec<&str> = s
        .split(|c: char| c == ',' || c.is_whitespace())
        .filter(|e| !e.is_empty())
        .collect();
    if entries.len() > MAX_PORTS {
        return None;
    }
    let mut out: Vec<String> = Vec::new();
    for entry in entries {
        let (port, proto) = match entry.split_once('/') {
            Some((p, proto)) => (p, Some(proto.to_ascii_lowercase())),
            None => (entry, None),
        };
        let n: u16 = port.parse().ok().filter(|n| *n > 0)?;
        if port.starts_with('0') {
            return None;
        }
        let word = match proto.as_deref() {
            None => n.to_string(),
            Some(p @ ("tcp" | "udp")) => format!("{n}/{p}"),
            Some(_) => return None,
        };
        if !out.contains(&word) {
            out.push(word);
        }
    }
    Some(out.join(" "))
}

const MAX_URL_LEN: usize = 2048;

/// An `http://` or `https://` address with a host, scheme in lower case; `None` when it is
/// not one. A user name or password (`user:pass@`) is refused: a probe never holds a secret,
/// and the address shows in logs. Only visible ASCII is taken, so the address is one word.
fn web_url(s: &str) -> Option<String> {
    if s.len() > MAX_URL_LEN || !s.chars().all(|c| c.is_ascii_graphic()) {
        return None;
    }
    let lower = s.to_ascii_lowercase();
    let scheme = ["http://", "https://"]
        .into_iter()
        .find(|p| lower.starts_with(p))?;
    let rest = &s[scheme.len()..];
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    if authority.contains('@') {
        return None;
    }
    let (host, port) = match authority.strip_prefix('[') {
        // [2001:db8::1]:8080
        Some(v6) => {
            let (addr, after) = v6.split_once(']')?;
            let ok = !addr.is_empty() && addr.chars().all(|c| c.is_ascii_hexdigit() || c == ':');
            (ok.then_some(addr)?, after.strip_prefix(':'))
        }
        None => match authority.split_once(':') {
            Some((h, p)) => (h, Some(p)),
            None => (authority, None),
        },
    };
    let host_ok = !host.is_empty()
        && host
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | ':'));
    let port_ok = port.is_none_or(|p| p.parse::<u16>().is_ok_and(|n| n > 0));
    (host_ok && port_ok).then(|| format!("{scheme}{rest}"))
}

/// Android application id, as accepted by the device actions.
pub fn valid_package(name: &str) -> bool {
    name.contains('.')
        && name.len() <= 255
        && name.chars().next().is_some_and(|c| c.is_ascii_alphabetic())
        && name
            .split('.')
            .all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'))
}

/// POSIX single-quoted word: safe for any byte except NUL, which the
/// validators above already refuse.
pub fn shell_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}

/// The lines a script starts with: strict mode, then one export per value.
/// `secrets` maps a secret reference to its resolved value; a reference
/// without one is an error so a run never starts half-configured.
pub fn preamble(
    values: &BTreeMap<String, ParamValue>,
    secrets: &BTreeMap<String, String>,
) -> Result<String, String> {
    Ok(format!(
        "set -euo pipefail\n{}",
        exports("SV_", values, secrets)?
    ))
}

/// One `export <prefix><NAME>=<word>` line per value, in map order. Fails
/// when a secret is not resolved or a value holds a NUL byte.
pub(crate) fn exports(
    prefix: &str,
    values: &BTreeMap<String, ParamValue>,
    secrets: &BTreeMap<String, String>,
) -> Result<String, String> {
    let mut out = String::new();
    for (name, value) in values {
        let word = match value {
            ParamValue::Text(s) if s.contains('\0') => {
                return Err(format!("the setting `{name}` holds a NUL byte"));
            }
            ParamValue::Text(s) => shell_quote(s),
            ParamValue::Int(n) => n.to_string(),
            ParamValue::Bool(b) => if *b { "1" } else { "0" }.to_string(),
            ParamValue::SecretRef(r) => {
                let s = secrets
                    .get(r)
                    .ok_or_else(|| format!("the secret for `{name}` is missing"))?;
                if s.contains('\0') {
                    return Err(format!("the secret for `{name}` holds a NUL byte"));
                }
                shell_quote(s)
            }
        };
        out.push_str(&format!(
            "export {prefix}{}={word}\n",
            name.to_ascii_uppercase()
        ));
    }
    Ok(out)
}

#[cfg(test)]
mod tests;
