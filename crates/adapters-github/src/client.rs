//! The blocking [`Client`]: security settings for every call, the ETag cache,
//! the rate-limit memory, the allowed-URL guard, and the transport seam that
//! keeps the network out of the tests. The repository and deploy-key calls
//! are here; the account calls and the sign-in calls are in the children.

mod account;
mod alerts;
mod signin;
mod transport;

use self::transport::{HttpRequest, SharedTransport, Transport};
use crate::cache::Cache;
use crate::endpoint;
use crate::keys::{check_title, PublicKey};
use crate::names::check_branch;
use crate::secret::check_token;
use crate::wire::{self, Method, Request, Response, MAX_BODY_BYTES, PER_PAGE};
use crate::{Commit, DeployKey, Error, Repo, RepoName, Run};
use std::fmt;
use std::hash::{BuildHasher, RandomState};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// The REST API version asked for. It is GitHub's default and is supported
/// until 2028-03-10 (docs.github.com/en/rest/about-the-rest-api/api-versions).
const API_VERSION: &str = "2022-11-28";
/// Pages of a list read at most ([`PER_PAGE`] items each, so 1,000 items).
const MAX_PAGES: usize = 10;
/// Added to a refusal of the deploy-key calls, which need more than reading.
const ADMIN_HINT: &str = "the token needs the Administration permission, read and write, on this repository to manage deploy keys";

/// A GitHub REST client. Blocking: each request may take up to 15 seconds,
/// and the deploy-key methods make several, so run them off the UI thread.
/// It is `Send + Sync`; make one and share it, so the ETag cache and the
/// rate-limit memory serve every call.
pub struct Client {
    transport: Box<dyn Transport>,
    cache: Mutex<Cache>,
    /// Until then every call fails with [`Error::RateLimited`] at once.
    blocked_until: Mutex<Option<Instant>>,
    /// Keys the token hash used in cache keys; random per client.
    hasher: RandomState,
}

impl Client {
    pub fn new() -> Client {
        Client::with_transport(Box::new(SharedTransport::new()))
    }

    fn with_transport(transport: Box<dyn Transport>) -> Client {
        Client {
            transport,
            cache: Mutex::new(Cache::default()),
            blocked_until: Mutex::new(None),
            hasher: RandomState::new(),
        }
    }

    /// Repository metadata; proves the token can see the repository.
    pub fn repo(&self, token: &str, repo: &RepoName) -> Result<Repo, Error> {
        self.call(token, &wire::repo(repo), wire::parse_repo)
    }

    /// The newest commit of a branch. Fails with [`Error::Invalid`] when
    /// [`check_branch`] refuses the branch.
    /// GET /repos/{owner}/{repo}/commits?sha={branch}&per_page=1
    pub fn head(&self, token: &str, repo: &RepoName, branch: &str) -> Result<Commit, Error> {
        check_branch(branch).map_err(Error::Invalid)?;
        self.call(token, &wire::head(repo, branch), wire::parse_head)
    }

    /// The newest GitHub Actions run of a branch, if the repository has any.
    /// Fails with [`Error::Invalid`] when [`check_branch`] refuses the branch.
    /// GET /repos/{owner}/{repo}/actions/runs?branch={branch}&per_page=1
    pub fn latest_run(
        &self,
        token: &str,
        repo: &RepoName,
        branch: &str,
    ) -> Result<Option<Run>, Error> {
        check_branch(branch).map_err(Error::Invalid)?;
        self.call(
            token,
            &wire::latest_run(repo, branch),
            wire::parse_latest_run,
        )
    }

    /// The repository's deploy keys, up to 1,000. A refusal says the token
    /// needs the Administration permission.
    pub fn deploy_keys(&self, token: &str, repo: &RepoName) -> Result<Vec<DeployKey>, Error> {
        collect_pages(|page| {
            self.call(
                token,
                &wire::deploy_keys(repo, page),
                wire::parse_deploy_keys,
            )
            .map_err(admin_hint)
        })
    }

    /// Registers `public_key` read-only unless a key with the same key
    /// material is already there. Returns the key and whether it was added
    /// now. Fails with [`Error::Invalid`] unless `public_key` is one line
    /// `ssh-ed25519 <base64> [comment]` and `title` one line of 1 to 100
    /// characters, and when the existing copy of the key is NOT read-only
    /// (the app never keeps a write key). The comment is not sent.
    pub fn ensure_deploy_key(
        &self,
        token: &str,
        repo: &RepoName,
        title: &str,
        public_key: &str,
    ) -> Result<(DeployKey, bool), Error> {
        let ours = PublicKey::parse(public_key)?;
        check_title(title)?;
        let existing = self.deploy_keys(token, repo)?;
        if let Some(key) = existing.into_iter().find(|key| ours.matches(&key.key)) {
            if !key.read_only {
                return Err(Error::Invalid(
                    "This key is already on the repository with write access. Remove it there, then try again: the app only keeps read-only deploy keys.".into(),
                ));
            }
            return Ok((key, false));
        }
        let request = wire::add_deploy_key(repo, title.trim(), &ours.line());
        let key = self
            .call(token, &request, |response| {
                if response.status != 201 {
                    return Err(Error::Unexpected {
                        status: response.status,
                        message: "GitHub did not answer 201 Created".into(),
                    });
                }
                wire::parse_deploy_key(response)
            })
            .map_err(admin_hint)?;
        if !key.read_only {
            return Err(Error::Unexpected {
                status: 201,
                message: "GitHub added the key with write access; remove it on GitHub".into(),
            });
        }
        Ok((key, true))
    }

    /// Sends `request`, parses the answer, and blanks the token out of any
    /// error on the way back.
    fn call<T>(
        &self,
        token: &str,
        request: &Request,
        parse: impl FnOnce(&Response) -> Result<T, Error>,
    ) -> Result<T, Error> {
        self.send(token, request)
            .and_then(|response| parse(&response))
            .map_err(|error| error.redacted(token))
    }

    /// One exchange with the rate-limit memory and the ETag cache around it.
    /// Returns only 2xx responses; a 304 comes back as the cached 200.
    fn send(&self, token: &str, request: &Request) -> Result<Response, Error> {
        check_token(token)?;
        if let Some(retry_after_secs) = self.blocked_for() {
            return Err(Error::RateLimited { retry_after_secs });
        }
        let url = endpoint::api_url(&request.path);
        let cache_key =
            (request.method == Method::Get).then(|| (url.clone(), self.hasher.hash_one(token)));
        let mut headers = vec![
            ("accept", "application/vnd.github+json".to_owned()),
            ("x-github-api-version", API_VERSION.to_owned()),
        ];
        if let Some(key) = &cache_key {
            if let Some(etag) = lock(&self.cache).etag(key) {
                headers.push(("if-none-match", etag.to_owned()));
            }
        }
        if request.body.is_some() {
            headers.push(("content-type", "application/json".to_owned()));
        }
        let response = self.exchange(&HttpRequest {
            method: request.method,
            url: &url,
            headers,
            body: request.body.as_deref(),
            token: Some(token),
            max_body: MAX_BODY_BYTES,
        })?;
        if response.status == 304 {
            let cached = cache_key
                .as_ref()
                .and_then(|key| lock(&self.cache).body(key).map(<[u8]>::to_vec));
            return match cached {
                Some(body) => Ok(Response {
                    status: 200,
                    headers: response.headers,
                    body,
                }),
                None => Err(Error::Unexpected {
                    status: 304,
                    message: "GitHub said nothing changed, but this app has no earlier copy".into(),
                }),
            };
        }
        if let Some(retry_after_secs) = wire::rate_limit_wait(&response, now_epoch()) {
            *lock(&self.blocked_until) =
                Instant::now().checked_add(Duration::from_secs(retry_after_secs));
            return Err(Error::RateLimited { retry_after_secs });
        }
        if !(200..=299).contains(&response.status) {
            // The token goes before the message is read: it is shortened, and
            // a cut-off token would no longer match the redaction.
            wire::check_status(&Response {
                status: response.status,
                headers: response.headers.clone(),
                body: wire::blank(&response.body, token.as_bytes()),
            })?;
        }
        wire::check_status(&response)?;
        if let (Some(key), 200, Some(etag)) = (cache_key, response.status, response.header("etag"))
        {
            // The ETag goes back as a header, so keep only one that is valid as one.
            if etag.len() <= 200 && etag.bytes().all(|b| b.is_ascii_graphic() || b == b' ') {
                lock(&self.cache).store(key, etag.to_owned(), response.body.clone());
            }
        }
        Ok(response)
    }

    /// Hands `request` to the transport if its URL is one this crate may
    /// call ([`endpoint::allowed`]), and refuses a body over its limit.
    fn exchange(&self, request: &HttpRequest<'_>) -> Result<Response, Error> {
        if !endpoint::allowed(request.method, request.url) {
            return Err(Error::Invalid(
                "This app only sends requests to api.github.com and to GitHub's sign-in pages."
                    .into(),
            ));
        }
        let response = self.transport.send(request)?;
        if response.body.len() > request.max_body {
            return Err(wire::too_large(response.status, request.max_body));
        }
        Ok(response)
    }

    /// Seconds left of a remembered rate limit, rounded up.
    fn blocked_for(&self) -> Option<u64> {
        let mut blocked = lock(&self.blocked_until);
        let until = (*blocked)?;
        let now = Instant::now();
        if now >= until {
            *blocked = None;
            return None;
        }
        let millis = u64::try_from((until - now).as_millis()).unwrap_or(u64::MAX);
        Some(millis.div_ceil(1000).max(1))
    }
}

impl Default for Client {
    fn default() -> Client {
        Client::new()
    }
}

impl fmt::Debug for Client {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Client").finish_non_exhaustive()
    }
}

/// Reads pages 1, 2, ... of a list until one holds fewer than [`PER_PAGE`]
/// items, and keeps at most [`MAX_PAGES`] pages' worth: a longer list is cut,
/// not an error.
fn collect_pages<T>(
    mut fetch: impl FnMut(usize) -> Result<Vec<T>, Error>,
) -> Result<Vec<T>, Error> {
    let mut items = Vec::new();
    for page in 1..=MAX_PAGES {
        let batch = fetch(page)?;
        let full = batch.len() >= PER_PAGE;
        items.extend(batch);
        if !full {
            break;
        }
    }
    items.truncate(MAX_PAGES * PER_PAGE);
    Ok(items)
}

/// Says, on a refusal of a deploy-key call, which permission is missing.
/// A 404 becomes a refusal too, since the caller has already seen the
/// repository and the likely cause is the missing permission.
fn admin_hint(error: Error) -> Error {
    match error {
        Error::Forbidden(message) => Error::Forbidden(format!("{message}; {ADMIN_HINT}")),
        Error::NotFound => Error::Forbidden(format!(
            "deploy keys not found, or the token has no access to them; {ADMIN_HINT}"
        )),
        other => other,
    }
}

fn now_epoch() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .unwrap_or(0)
}

/// A panic elsewhere must not lock every later call out, and both guarded
/// values stay valid whatever point a panic stopped at.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod canned;
#[cfg(test)]
mod tests;
