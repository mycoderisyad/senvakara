//! Web server sites from the lines the scan lets through: `server_name`
//! lines of nginx and the site address lines of a Caddyfile. Parsing is
//! tolerant: a name that does not look like a host name (a regex, a
//! variable, the catch-all `_`) is skipped, never guessed at.

use super::locator::{valid_site, SiteServer};
use super::sections::marker;

/// One site name and the file it was found in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Site {
    pub server: SiteServer,
    pub name: String,
    pub file: String,
}

/// What the web server sections gave.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Sites {
    pub found: Vec<Site>,
    /// Files and directories the SSH user could not read.
    pub unreadable: Vec<String>,
}

/// Longest path kept in a message.
const MAX_PATH_LEN: usize = 200;

fn keep(name: &str) -> Option<String> {
    let name = name.trim_matches(|c| c == '"' || c == '\'');
    let catch_all = matches!(name, "" | "_" | "localhost" | "default_server");
    (!catch_all && valid_site(name)).then(|| name.to_string())
}

fn push(sites: &mut Sites, site: Site) {
    let seen = sites
        .found
        .iter()
        .any(|known| known.server == site.server && known.name == site.name);
    if !seen {
        sites.found.push(site);
    }
}

fn unreadable(sites: &mut Sites, line: &str) -> bool {
    let Some(path) = marker(line, "UNREADABLE") else {
        return false;
    };
    let path: String = path.chars().take(MAX_PATH_LEN).collect();
    if !path.is_empty() && !sites.unreadable.contains(&path) {
        sites.unreadable.push(path);
    }
    true
}

/// Parses the `NGINX` section.
pub(super) fn parse_nginx(lines: &[&str]) -> Sites {
    let mut sites = Sites::default();
    let mut file = String::new();
    for line in lines {
        if let Some(path) = marker(line, "FILE") {
            file = path.chars().take(MAX_PATH_LEN).collect();
            continue;
        }
        if unreadable(&mut sites, line) {
            continue;
        }
        let Some(rest) = line.trim_start().strip_prefix("server_name") else {
            continue;
        };
        let names = rest.split(';').next().unwrap_or_default();
        for name in names.split_whitespace().filter_map(keep) {
            push(
                &mut sites,
                Site {
                    server: SiteServer::Nginx,
                    name,
                    file: file.clone(),
                },
            );
        }
    }
    sites
}

/// Parses the `CADDY` section: lines such as
/// `shop.example.com, www.shop.example.com {`.
pub(super) fn parse_caddy(lines: &[&str]) -> Sites {
    let mut sites = Sites::default();
    for line in lines {
        if marker(line, "ABSENT").is_some() || unreadable(&mut sites, line) {
            continue;
        }
        let Some(addresses) = line.trim_end().strip_suffix('{') else {
            continue;
        };
        for address in addresses.split([',', ' ', '\t']) {
            let host = address
                .strip_prefix("https://")
                .or_else(|| address.strip_prefix("http://"))
                .unwrap_or(address);
            let host = host.split('/').next().unwrap_or_default();
            if let Some(name) = keep(host) {
                push(
                    &mut sites,
                    Site {
                        server: SiteServer::Caddy,
                        name,
                        file: "/etc/caddy/Caddyfile".to_string(),
                    },
                );
            }
        }
    }
    sites
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nginx_names_are_read_and_catch_alls_and_regexes_skipped() {
        let sites = parse_nginx(&[
            "@@UNREADABLE /etc/nginx/conf.d",
            "@@FILE /etc/nginx/sites-enabled/shop",
            "    server_name shop.example.com www.shop.example.com;",
            "\tserver_name _;",
            "@@FILE /etc/nginx/sites-enabled/api",
            "server_name ~^(?<sub>.+)\\.example\\.com$ api.example.com; # note",
            "server_name shop.example.com;",
            "@@UNREADABLE /etc/nginx/sites-enabled/secret",
        ]);
        let names: Vec<&str> = sites.found.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(
            names,
            [
                "shop.example.com",
                "www.shop.example.com",
                "api.example.com"
            ]
        );
        assert_eq!(sites.found[2].file, "/etc/nginx/sites-enabled/api");
        assert_eq!(
            sites.unreadable,
            ["/etc/nginx/conf.d", "/etc/nginx/sites-enabled/secret"]
        );
    }

    #[test]
    fn caddy_addresses_lose_their_scheme_and_global_blocks_are_skipped() {
        let sites = parse_caddy(&[
            "{",
            "shop.example.com, https://www.shop.example.com {",
            ":8080 {",
            "localhost {",
            "http://blog.example.com/path {",
        ]);
        let names: Vec<&str> = sites.found.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(
            names,
            [
                "shop.example.com",
                "www.shop.example.com",
                ":8080",
                "blog.example.com"
            ]
        );
        let hidden = parse_caddy(&["@@UNREADABLE /etc/caddy/Caddyfile"]);
        assert!(hidden.found.is_empty());
        assert_eq!(hidden.unreadable, ["/etc/caddy/Caddyfile"]);
    }
}
