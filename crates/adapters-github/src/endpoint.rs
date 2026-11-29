//! The only URLs this crate may send a request to (ADR-032): any API path on
//! `https://api.github.com`, and exactly two sign-in pages on
//! `https://github.com`. [`allowed`] is checked right before every request
//! reaches the transport, so no other URL can be called, whatever builds it.

use crate::wire::Method;

/// Every API call goes here.
pub(crate) const API_BASE: &str = "https://api.github.com";
/// The device flow's first step: asks GitHub for a user code.
pub(crate) const DEVICE_CODE_URL: &str = "https://github.com/login/device/code";
/// The device flow's polling and refresh endpoint.
pub(crate) const ACCESS_TOKEN_URL: &str = "https://github.com/login/oauth/access_token";

/// The full URL of an API path, which starts with `/`.
pub(crate) fn api_url(path: &str) -> String {
    format!("{API_BASE}{path}")
}

/// Whether a request may go to `url`: a POST to one of the two sign-in URLs,
/// or a GET or POST to a plain path under [`API_BASE`].
pub(crate) fn allowed(method: Method, url: &str) -> bool {
    if url == DEVICE_CODE_URL || url == ACCESS_TOKEN_URL {
        return method == Method::Post;
    }
    url.strip_prefix(API_BASE).is_some_and(plain_api_path)
}

/// A path that starts with `/`, holds only visible ASCII, and cannot reach
/// another host or climb out of the API: no `//`, `\`, `@`, `#`, and no `.`
/// or `..` segment before the query.
fn plain_api_path(path_and_query: &str) -> bool {
    let path = path_and_query
        .split_once('?')
        .map_or(path_and_query, |(path, _)| path);
    path.starts_with('/')
        && path_and_query.bytes().all(|b| b.is_ascii_graphic())
        && !path_and_query.contains(['\\', '@', '#'])
        && !path.contains("//")
        && !path
            .split('/')
            .any(|segment| segment == "." || segment == "..")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn api_paths_and_the_two_sign_in_pages_are_allowed() {
        for url in [
            "https://api.github.com/user",
            "https://api.github.com/repos/octo-org/site/commits?sha=release%2F1.2&per_page=1",
            "https://api.github.com/user/installations/7/repositories?per_page=100&page=2",
        ] {
            assert!(allowed(Method::Get, url), "{url}");
        }
        assert!(allowed(
            Method::Post,
            "https://api.github.com/repos/octo-org/site/keys"
        ));
        assert!(allowed(Method::Post, DEVICE_CODE_URL));
        assert!(allowed(Method::Post, ACCESS_TOKEN_URL));
    }

    #[test]
    fn every_other_url_is_refused() {
        for url in [
            "",
            "https://api.github.com",
            "http://api.github.com/user",
            "https://api.github.com.evil.example/user",
            "https://api.github.com@evil.example/user",
            "https://api.github.com//evil.example/user",
            "https://api.github.com/repos/../../user",
            "https://api.github.com/repos/./x",
            "https://api.github.com/user#x",
            "https://api.github.com/us er",
            "https://api.github.com/user\n",
            "https://api.github.com/\\evil",
            "https://github.com/",
            "https://github.com/login/device",
            "https://github.com/login/device/code?x=1",
            "https://github.com/login/oauth/access_token/",
            "https://github.com/login/oauth/authorize",
            "https://github.com.evil.example/login/device/code",
            "https://evil.example/login/oauth/access_token",
        ] {
            assert!(!allowed(Method::Get, url), "GET {url:?}");
            assert!(!allowed(Method::Post, url), "POST {url:?}");
        }
    }

    #[test]
    fn the_sign_in_pages_take_only_a_post() {
        assert!(!allowed(Method::Get, DEVICE_CODE_URL));
        assert!(!allowed(Method::Get, ACCESS_TOKEN_URL));
    }
}
