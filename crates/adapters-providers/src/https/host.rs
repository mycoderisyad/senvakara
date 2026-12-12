//! The closed list of hosts the app may call (ADR-032, ADR-046), and the
//! rule a path must pass before it is put after one of them. A URL is only
//! ever `https://` + [`Host::name`] + a checked path, so no other host can be
//! named, whatever text a caller passes.

use super::Method;

/// A host the app may send a request to. There is no variant for any other
/// host, and no way to build a [`Request`](super::Request) without one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Host {
    /// `api.github.com`: every GitHub API call.
    GitHubApi,
    /// `github.com`: only the two device-flow pages, POST only (ADR-032).
    GitHubSignIn,
    /// `api.vercel.com`.
    Vercel,
    /// `api.cloudflare.com`, only under `/client/v4/`.
    Cloudflare,
    /// `api.supabase.com`.
    Supabase,
}

/// The two sign-in pages on `github.com`.
const GITHUB_SIGN_IN_PATHS: [&str; 2] = ["/login/device/code", "/login/oauth/access_token"];

impl Host {
    pub const ALL: [Host; 5] = [
        Host::GitHubApi,
        Host::GitHubSignIn,
        Host::Vercel,
        Host::Cloudflare,
        Host::Supabase,
    ];

    /// The host name, as it goes into the URL and the TLS check.
    pub fn name(self) -> &'static str {
        match self {
            Host::GitHubApi => "api.github.com",
            Host::GitHubSignIn => "github.com",
            Host::Vercel => "api.vercel.com",
            Host::Cloudflare => "api.cloudflare.com",
            Host::Supabase => "api.supabase.com",
        }
    }

    /// Whether `path` (with its query) may be requested with `method` on
    /// this host: a plain path ([`plain_path`]) that also fits the host.
    pub(crate) fn allows(self, method: Method, path: &str) -> bool {
        if !plain_path(path) {
            return false;
        }
        match self {
            Host::GitHubSignIn => method == Method::Post && GITHUB_SIGN_IN_PATHS.contains(&path),
            Host::Cloudflare => path.starts_with("/client/v4/"),
            Host::GitHubApi | Host::Vercel | Host::Supabase => true,
        }
    }
}

/// A path that starts with `/`, holds only visible ASCII, and cannot reach
/// another host or climb out of the API: no `//`, `\`, `@`, `#`, and no `.`
/// or `..` segment before the query. At most 8 KiB.
pub(crate) fn plain_path(path_and_query: &str) -> bool {
    let path = path_and_query
        .split_once('?')
        .map_or(path_and_query, |(path, _)| path);
    path.starts_with('/')
        && path_and_query.len() <= 8 * 1024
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
    fn every_host_is_one_of_the_four_providers_api_hosts_or_github_sign_in() {
        let names: Vec<&str> = Host::ALL.iter().map(|host| host.name()).collect();
        assert_eq!(
            names,
            [
                "api.github.com",
                "github.com",
                "api.vercel.com",
                "api.cloudflare.com",
                "api.supabase.com"
            ]
        );
    }

    #[test]
    fn plain_api_paths_are_allowed() {
        for path in [
            "/user",
            "/repos/octo-org/site/commits?sha=release%2F1.2&per_page=1",
            "/v7/deployments?projectId=prj_1&limit=20",
        ] {
            assert!(Host::GitHubApi.allows(Method::Get, path), "{path}");
            assert!(Host::Vercel.allows(Method::Post, path), "{path}");
        }
        assert!(Host::Cloudflare.allows(Method::Get, "/client/v4/accounts"));
        assert!(Host::GitHubSignIn.allows(Method::Post, "/login/device/code"));
        assert!(Host::GitHubSignIn.allows(Method::Post, "/login/oauth/access_token"));
    }

    #[test]
    fn paths_that_could_reach_another_host_or_climb_out_are_refused() {
        for path in [
            "",
            "user",
            "//evil.example/x",
            "@evil.example/x",
            "/x@evil.example",
            "/repos/../../user",
            "/repos/./x",
            "/user#x",
            "/us er",
            "/user\n",
            "/\\evil",
            "/caf\u{e9}",
        ] {
            for host in Host::ALL {
                assert!(!host.allows(Method::Get, path), "{host:?} GET {path:?}");
                assert!(!host.allows(Method::Post, path), "{host:?} POST {path:?}");
            }
        }
        assert!(!Host::GitHubApi.allows(Method::Get, &format!("/{}", "a".repeat(8 * 1024))));
    }

    #[test]
    fn github_sign_in_takes_only_its_two_pages_by_post_and_cloudflare_only_v4() {
        assert!(!Host::GitHubSignIn.allows(Method::Get, "/login/device/code"));
        for path in [
            "/",
            "/login/device",
            "/login/device/code?x=1",
            "/login/oauth/authorize",
        ] {
            assert!(!Host::GitHubSignIn.allows(Method::Post, path), "{path}");
        }
        assert!(!Host::Cloudflare.allows(Method::Get, "/client/v3/accounts"));
        assert!(!Host::Cloudflare.allows(Method::Get, "/accounts"));
    }
}
