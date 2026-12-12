//! A site's certificate read from a host without root: one TLS handshake
//! by `openssl s_client` on the host (the way of the workflow module
//! `monitoring.certificate`), its output parsed here. The certificate
//! files under `/etc/letsencrypt` are root-only (MON-SPIKE-03), and a
//! handshake sees what visitors see.
//!
//! The host's output is hostile input: only its first
//! [`MAX_CERT_OUTPUT`] bytes are read, the first PEM block is decoded and
//! its not-after time read by [`cert_not_after`]; anything else is a
//! failure with a fixed sentence, never the host's text.

use serde::{Deserialize, Serialize};

use super::der::cert_not_after;
use crate::logquery::shell_quote;
use crate::security::digest::decode_base64;

/// Bytes of the handshake's output that are read; the command cuts there.
pub const MAX_CERT_OUTPUT: usize = 64 * 1024;
/// Seconds the handshake may take on the host.
pub const CERT_HANDSHAKE_SECS: u32 = 10;

/// The marker of the command's own lines.
const MARK: &str = "@@SV-CERT";
const BEGIN: &str = "-----BEGIN CERTIFICATE-----";
const END: &str = "-----END CERTIFICATE-----";
/// Longest host name (RFC 1035) and IPv6 text form.
const MAX_HOST: usize = 253;

/// Where a certificate is read from: a host name or address and a port.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CertTarget {
    pub host: String,
    pub port: u16,
}

/// Why an endpoint gives no handshake target.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum CertTargetError {
    #[error("the endpoint is not an https:// address, so it has no certificate")]
    NotHttps,
    #[error("the endpoint's host name is not one this read accepts")]
    BadHost,
    #[error("the endpoint's port is not a number from 1 to 65535")]
    BadPort,
}

impl CertTarget {
    /// The target of an `https://` URL: its host and port (443 when none
    /// is given). A URL with user information is refused, so no
    /// credential reaches a command line.
    pub fn from_url(url: &str) -> Result<CertTarget, CertTargetError> {
        let url = url.trim();
        let scheme = url.get(..8).ok_or(CertTargetError::NotHttps)?;
        if !scheme.eq_ignore_ascii_case("https://") {
            return Err(CertTargetError::NotHttps);
        }
        let rest = &url[8..];
        let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
        let authority = &rest[..end];
        if authority.contains('@') {
            return Err(CertTargetError::BadHost);
        }
        let (host, port) = match authority.strip_prefix('[') {
            Some(inner) => {
                let (address, after) = inner.split_once(']').ok_or(CertTargetError::BadHost)?;
                if !valid_ipv6(address) {
                    return Err(CertTargetError::BadHost);
                }
                (format!("[{address}]"), after)
            }
            None => {
                let at = authority.find(':').unwrap_or(authority.len());
                let host = &authority[..at];
                if !valid_name(host) {
                    return Err(CertTargetError::BadHost);
                }
                (host.to_ascii_lowercase(), &authority[at..])
            }
        };
        let port = match port {
            "" => 443,
            _ => port
                .strip_prefix(':')
                .filter(|p| !p.is_empty() && p.len() <= 5 && p.bytes().all(|b| b.is_ascii_digit()))
                .and_then(|p| p.parse::<u16>().ok())
                .filter(|p| *p != 0)
                .ok_or(CertTargetError::BadPort)?,
        };
        Ok(CertTarget { host, port })
    }

    /// Whether the host is an address, which is sent no server name (SNI
    /// carries names only, RFC 6066 §3).
    fn is_address(&self) -> bool {
        self.host.starts_with('[') || self.host.parse::<std::net::Ipv4Addr>().is_ok()
    }

    /// The `sh` script of one read-only handshake: no client certificate,
    /// nothing sent after it, at most [`CERT_HANDSHAKE_SECS`] when
    /// `timeout` exists, output cut at [`MAX_CERT_OUTPUT`] bytes.
    pub fn command(&self) -> String {
        let connect = shell_quote(&format!("{}:{}", self.host, self.port));
        let name = match self.is_address() {
            true => String::new(),
            false => format!(" -servername {}", shell_quote(&self.host)),
        };
        format!(
            "export LC_ALL=C\n\
             command -v openssl >/dev/null 2>&1 || {{ echo '{MARK} notinstalled'; exit 0; }}\n\
             t=\n\
             command -v timeout >/dev/null 2>&1 && t='timeout -k 1 {CERT_HANDSHAKE_SECS}'\n\
             {{ $t openssl s_client -connect {connect}{name} </dev/null 2>&1; \
             echo \"{MARK} exit:$?\"; }} | head -c {MAX_CERT_OUTPUT}\n"
        )
    }
}

/// A DNS name: labels of ASCII letters, digits and `-`, none empty or
/// starting or ending with `-`; or a dotted IPv4 address.
fn valid_name(host: &str) -> bool {
    if host.is_empty() || host.len() > MAX_HOST {
        return false;
    }
    let host = host.strip_suffix('.').unwrap_or(host);
    !host.is_empty()
        && host.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
}

fn valid_ipv6(address: &str) -> bool {
    address.len() <= 45 && address.parse::<std::net::Ipv6Addr>().is_ok()
}

/// What one handshake gave.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CertRead {
    /// The leaf certificate's not-after time, in Unix seconds.
    Found {
        not_after: i64,
    },
    /// No `openssl` on the host.
    NotInstalled,
    Failed(CertFailure),
}

/// Why a handshake gave no certificate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CertFailure {
    TimedOut,
    Refused,
    NoName,
    Unreachable,
    NotTls,
    ClosedEarly,
    HandshakeRefused,
    NoCertificate,
    /// A certificate came that the DER walk cannot read.
    Unreadable,
}

impl CertFailure {
    /// The reason as part of a sentence.
    pub fn sentence(self) -> &'static str {
        match self {
            CertFailure::TimedOut => "the server did not answer within 10 s",
            CertFailure::Refused => "the connection was refused",
            CertFailure::NoName => "the name cannot be resolved from the host",
            CertFailure::Unreachable => "the server cannot be reached from the host",
            CertFailure::NotTls => "the port does not speak TLS",
            CertFailure::ClosedEarly => "the connection was closed during the handshake",
            CertFailure::HandshakeRefused => "the server refused the handshake",
            CertFailure::NoCertificate => "no certificate was presented",
            CertFailure::Unreadable => "the certificate's expiry date cannot be read",
        }
    }
}

/// Reads the output of [`CertTarget::command`]: the first PEM certificate
/// in it, else why there is none. Only the first [`MAX_CERT_OUTPUT`]
/// bytes are looked at.
pub fn read_cert_output(output: &[u8]) -> CertRead {
    let output = &output[..output.len().min(MAX_CERT_OUTPUT)];
    let text = String::from_utf8_lossy(output);
    let missing = format!("{MARK} notinstalled");
    if text.lines().any(|line| line.trim_end() == missing) {
        return CertRead::NotInstalled;
    }
    if let Some(der) = first_pem_certificate(&text) {
        return match cert_not_after(&der) {
            Some(not_after) => CertRead::Found { not_after },
            None => CertRead::Failed(CertFailure::Unreadable),
        };
    }
    let exit = text
        .lines()
        .rev()
        .find_map(|line| line.trim_end().strip_prefix(MARK)?.strip_prefix(" exit:"))
        .and_then(|code| code.parse::<u32>().ok());
    if matches!(exit, Some(124 | 137)) {
        return CertRead::Failed(CertFailure::TimedOut);
    }
    CertRead::Failed(failure_of(&text.to_ascii_lowercase()))
}

/// The failure that `openssl s_client`'s error text names.
fn failure_of(lower: &str) -> CertFailure {
    let has = |words: &[&str]| words.iter().any(|w| lower.contains(w));
    if has(&["connection refused"]) {
        CertFailure::Refused
    } else if has(&[
        "name or service not known",
        "temporary failure in name resolution",
        "no address associated",
        "nodename nor servname",
    ]) {
        CertFailure::NoName
    } else if has(&["no route to host", "network is unreachable"]) {
        CertFailure::Unreachable
    } else if has(&[
        "wrong version number",
        "packet length too long",
        "record layer failure",
        "http request",
    ]) {
        CertFailure::NotTls
    } else if has(&["connection reset", "unexpected eof"]) {
        CertFailure::ClosedEarly
    } else if has(&["alert"]) {
        CertFailure::HandshakeRefused
    } else {
        CertFailure::NoCertificate
    }
}

/// The DER bytes of the first PEM `CERTIFICATE` block of `text`, `None`
/// when there is no whole block or its base64 is broken.
fn first_pem_certificate(text: &str) -> Option<Vec<u8>> {
    let start = text.find(BEGIN)? + BEGIN.len();
    let length = text[start..].find(END)?;
    let body: String = text[start..start + length]
        .chars()
        .filter(|c| !c.is_ascii_whitespace())
        .collect();
    decode_base64(&body)
}

#[cfg(test)]
mod tests;
