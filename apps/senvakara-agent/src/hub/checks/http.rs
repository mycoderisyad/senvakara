//! HTTP and HTTPS checks through ureq (the app's one HTTPS client), each
//! request pinned to the address the SSRF rule vetted.
//!
//! No proxy from the environment, no connection pool, no compression, a
//! global time-out over the whole request, a cap on the body read. A
//! redirect is followed only when the check says so, only to the same host
//! without a downgrade from https to http, at most 3 times, and each new
//! address is resolved and vetted like the first.

use std::io::Read;
use std::net::SocketAddr;
use std::time::{Duration, Instant};

use senvakara_monitor_core::protocol::{CheckSpec, HttpMethod, HttpTarget};
use ureq::config::Config;
use ureq::http::Uri;
use ureq::unversioned::resolver::{ResolvedSocketAddrs, Resolver};
use ureq::unversioned::transport::{DefaultConnector, NextTimeout};
use ureq::Agent;

use super::{body, vet, Net};

/// Redirects followed at most.
const MAX_REDIRECTS: usize = 3;
/// Longest URL accepted, in a check and in a `Location`.
pub(crate) const MAX_URL: usize = 2048;

/// A parsed check URL.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Url {
    pub(crate) https: bool,
    /// Without brackets for an IPv6 literal.
    pub(crate) host: String,
    pub(crate) port: u16,
    pub(crate) text: String,
}

/// Reads an `http://` or `https://` URL without user information.
pub(crate) fn parse_url(text: &str) -> Result<Url, String> {
    if text.len() > MAX_URL {
        return Err(format!("the URL is longer than {MAX_URL} bytes"));
    }
    let uri: Uri = text
        .parse()
        .map_err(|_| "the URL is not a valid http:// or https:// URL".to_owned())?;
    let https = match uri.scheme_str() {
        Some("https") => true,
        Some("http") => false,
        _ => return Err("the URL must start with http:// or https://".to_owned()),
    };
    let authority = uri.authority().ok_or("the URL has no host")?;
    if authority.as_str().contains('@') {
        return Err("the URL must not carry a user name or password".to_owned());
    }
    let host = authority.host();
    let host = host
        .strip_prefix('[')
        .and_then(|h| h.strip_suffix(']'))
        .unwrap_or(host);
    if !vet::is_host(host) {
        return Err("the URL's host is not a valid name or address".to_owned());
    }
    let port = authority.port_u16().unwrap_or(if https { 443 } else { 80 });
    Ok(Url {
        https,
        host: host.to_owned(),
        port,
        text: text.to_owned(),
    })
}

/// Runs one HTTP check; the time is from the first request to the last
/// answer's headers.
pub(crate) fn check(
    spec: &CheckSpec,
    target: &HttpTarget,
    net: &Net,
    deadline: Instant,
) -> Result<u32, String> {
    let mut url = parse_url(&target.url)?;
    let started = Instant::now();
    let mut hops = 0;
    loop {
        let address = vet::vetted(
            &url.host,
            url.port,
            spec.allow_private,
            remaining(deadline)?,
        )?;
        let agent = agent(net, address, remaining(deadline)?);
        let sent = match target.method {
            HttpMethod::Get => agent.get(url.text.as_str()).call(),
            HttpMethod::Head => agent.head(url.text.as_str()).call(),
        };
        let response = sent.map_err(|error| describe(&error, spec.timeout_secs))?;
        let elapsed = u32::try_from(started.elapsed().as_millis()).unwrap_or(u32::MAX);
        let status = response.status().as_u16();
        if target.follow_redirects && (300..400).contains(&status) && status != 304 {
            if hops == MAX_REDIRECTS {
                return Err(format!("more than {MAX_REDIRECTS} redirects"));
            }
            let location = response
                .headers()
                .get("location")
                .and_then(|value| value.to_str().ok())
                .ok_or_else(|| format!("status {status} without a usable Location"))?;
            url = follow(&url, location)?;
            hops += 1;
            continue;
        }
        if !body::accepts(&target.accepted, status) {
            return Err(format!("status {status}"));
        }
        if let Some(matcher) = &target.body {
            let cap = u64::from(target.max_body_bytes);
            let mut bytes = Vec::new();
            response
                .into_body()
                .into_reader()
                .take(cap)
                .read_to_end(&mut bytes)
                .map_err(|_| "reading the body failed or timed out".to_owned())?;
            body::check(matcher, &bytes)?;
        }
        return Ok(elapsed);
    }
}

/// The URL a `Location` points to, if the redirect may be followed.
pub(crate) fn follow(base: &Url, location: &str) -> Result<Url, String> {
    let scheme = if base.https { "https" } else { "http" };
    let authority = if (base.https && base.port == 443) || (!base.https && base.port == 80) {
        bracketed(&base.host)
    } else {
        format!("{}:{}", bracketed(&base.host), base.port)
    };
    let absolute = if location.starts_with("http://") || location.starts_with("https://") {
        location.to_owned()
    } else if let Some(rest) = location.strip_prefix("//") {
        format!("{scheme}://{rest}")
    } else if location.starts_with('/') {
        format!("{scheme}://{authority}{location}")
    } else {
        let path = base.text.split('?').next().unwrap_or_default();
        let directory = path.rfind('/').map_or(path, |end| &path[..=end]);
        format!("{directory}{location}")
    };
    let next =
        parse_url(&absolute).map_err(|_| "a redirect points to an invalid URL".to_owned())?;
    if !next.host.eq_ignore_ascii_case(&base.host) {
        return Err("a redirect points to another host".to_owned());
    }
    if base.https && !next.https {
        return Err("a redirect goes from https to http".to_owned());
    }
    Ok(next)
}

fn bracketed(host: &str) -> String {
    if host.contains(':') {
        format!("[{host}]")
    } else {
        host.to_owned()
    }
}

fn remaining(deadline: Instant) -> Result<Duration, String> {
    deadline
        .checked_duration_since(Instant::now())
        .filter(|left| !left.is_zero())
        .ok_or_else(|| "the check timed out".to_owned())
}

/// An agent for one request to `address`.
fn agent(net: &Net, address: SocketAddr, timeout: Duration) -> Agent {
    let config = Agent::config_builder()
        .http_status_as_error(false)
        .max_redirects(0)
        .proxy(None)
        .timeout_global(Some(timeout))
        .max_idle_connections(0)
        .max_idle_connections_per_host(0)
        .user_agent(format!("senvakara-hub/{}", env!("CARGO_PKG_VERSION")))
        .tls_config(net.ureq_tls())
        .build();
    Agent::with_parts(config, DefaultConnector::new(), Pinned(address))
}

/// A resolver that answers every lookup with the vetted address, so ureq
/// never resolves the name a second time.
#[derive(Debug)]
struct Pinned(SocketAddr);

impl Resolver for Pinned {
    fn resolve(
        &self,
        _uri: &Uri,
        _config: &Config,
        _timeout: NextTimeout,
    ) -> Result<ResolvedSocketAddrs, ureq::Error> {
        let mut found = self.empty();
        found.push(self.0);
        Ok(found)
    }
}

/// A fixed sentence for a failed request; never the URL, which may hold a
/// token in its query.
fn describe(error: &ureq::Error, timeout_secs: u32) -> String {
    match error {
        ureq::Error::Timeout(_) => format!("no answer within {timeout_secs} s"),
        ureq::Error::Io(io) if super::timed_out(io) => {
            format!("no answer within {timeout_secs} s")
        }
        ureq::Error::Io(io) => match tls_cause(io) {
            Some(tls) => format!("TLS failed ({tls})"),
            None => super::connect_error(io),
        },
        ureq::Error::ConnectionFailed => "the connection failed".to_owned(),
        ureq::Error::Rustls(tls) => format!("TLS failed ({tls})"),
        ureq::Error::Tls(text) => format!("TLS failed ({text})"),
        ureq::Error::Protocol(_) => "the answer is not valid HTTP".to_owned(),
        ureq::Error::LargeResponseHeader(..) => "the answer's headers are too large".to_owned(),
        _ => "the request failed".to_owned(),
    }
}

/// The TLS error inside an I/O error; rustls reports a refused
/// certificate this way through ureq's transport.
fn tls_cause(error: &std::io::Error) -> Option<&rustls::Error> {
    error.get_ref()?.downcast_ref::<rustls::Error>()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn url(text: &str) -> Url {
        parse_url(text).unwrap()
    }

    #[test]
    fn urls_need_a_scheme_and_a_host_and_no_credentials() {
        let parsed = url("https://example.org/health?x=1");
        assert_eq!(
            (parsed.https, parsed.host.as_str(), parsed.port),
            (true, "example.org", 443)
        );
        assert_eq!(url("http://[::1]:8080/").host, "::1");
        assert_eq!(url("http://[::1]:8080/").port, 8080);
        for bad in [
            "ftp://example.org/",
            "example.org",
            "https://user:pw@example.org/",
            "https://exa mple.org/",
            "https://a_b.example/",
        ] {
            assert!(parse_url(bad).is_err(), "{bad}");
        }
        assert!(parse_url(&format!("https://e.org/{}", "a".repeat(MAX_URL))).is_err());
    }

    #[test]
    fn redirects_stay_on_the_same_host_without_a_downgrade() {
        let base = url("http://example.org:8080/a/b?q=1");
        assert_eq!(
            follow(&base, "/c").unwrap().text,
            "http://example.org:8080/c"
        );
        assert_eq!(
            follow(&base, "d").unwrap().text,
            "http://example.org:8080/a/d"
        );
        assert_eq!(
            follow(&base, "https://EXAMPLE.org/x").unwrap().text,
            "https://EXAMPLE.org/x"
        );
        assert!(follow(&base, "https://other.example/").is_err());
        assert!(follow(&base, "//other.example/").is_err());
        let secure = url("https://example.org/");
        assert!(follow(&secure, "http://example.org/").is_err());
        assert!(follow(&secure, "https://example.org:8443/x").is_ok());
    }
}
