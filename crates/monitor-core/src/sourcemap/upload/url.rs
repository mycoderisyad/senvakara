//! Bundle URLs: an application's file as the bundle names it, either a full
//! URL or a path after `~`, which stands for any scheme and host (Sentry
//! documentation, legacy source map uploads, "Multiple Origins": `~` is not
//! a glob, and a full URL is preferred over a `~` path).

/// `reference` (a `sourcemap` header) resolved against `base`, the URL of
/// the minified file: kept when it is a URL or `~/` path, put after the
/// origin when it starts with `/`, else joined to the directory of `base`
/// with `.` and `..` segments applied (never above the origin).
pub fn resolve_url(base: &str, reference: &str) -> String {
    if reference.contains("://") || reference.starts_with("~/") {
        return reference.to_owned();
    }
    let (origin, path) = split_origin(base);
    let joined = if reference.starts_with('/') {
        reference.to_owned()
    } else {
        let path = path.split(['?', '#']).next().unwrap_or_default();
        let dir = path.rsplit_once('/').map_or("", |(dir, _)| dir);
        format!("{dir}/{reference}")
    };
    let mut parts: Vec<&str> = Vec::new();
    for part in joined.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            part => parts.push(part),
        }
    }
    let rooted = origin.is_empty() && !base.starts_with('/') && !reference.starts_with('/');
    if rooted {
        parts.join("/")
    } else {
        format!("{origin}/{}", parts.join("/"))
    }
}

/// `url` as its origin and its path: `~` for `~/x`, `scheme://host` for a
/// URL (`app://` for `app:///x`), and nothing for a bare path.
pub fn split_origin(url: &str) -> (&str, &str) {
    if let Some(path) = url.strip_prefix('~') {
        if path.starts_with('/') {
            return ("~", path);
        }
    }
    let Some(scheme_end) = url.find("://") else {
        return ("", url);
    };
    let host_start = scheme_end + 3;
    let rest = url.get(host_start..).unwrap_or_default();
    match rest.find('/') {
        Some(at) => url.split_at(host_start + at),
        None => (url, "/"),
    }
}
