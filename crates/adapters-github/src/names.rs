//! Repository names and branch names, checked before they reach a URL.
//!
//! GitHub's REST docs do not spell out its exact naming rules, so these
//! checks are deliberately conservative: a name they refuse may exist on
//! GitHub, but nothing they accept can change the shape of a request path or
//! query (no `/` in a repository name, no `..`, no control characters, and
//! [`encode`] escapes whatever else could matter, such as `%`).

use std::fmt;

/// Longest owner (user or organisation) name GitHub allows.
const OWNER_MAX: usize = 39;
/// Longest repository name GitHub allows.
const NAME_MAX: usize = 100;
/// Longest branch name accepted, in bytes.
const BRANCH_MAX: usize = 255;

/// A checked `owner/name` pair.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct RepoName {
    owner: String,
    name: String,
}

impl RepoName {
    /// Parses `owner/name`, ignoring surrounding whitespace. Fails, with a
    /// sentence saying what to fix, unless the owner is 1 to 39 letters,
    /// digits or hyphens that neither starts nor ends with a hyphen, and the
    /// name is 1 to 100 letters, digits, `.`, `_` or `-`, is not `.` or `..`
    /// and does not end in `.git`.
    pub fn parse(text: &str) -> Result<RepoName, String> {
        let text = text.trim();
        let Some((owner, name)) = text.split_once('/') else {
            return Err("Write the repository as owner/name, for example octo-org/website.".into());
        };
        check_owner(owner)?;
        check_name(name)?;
        Ok(RepoName {
            owner: owner.to_owned(),
            name: name.to_owned(),
        })
    }

    pub fn owner(&self) -> &str {
        &self.owner
    }

    pub fn name(&self) -> &str {
        &self.name
    }
}

impl fmt::Display for RepoName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.owner, self.name)
    }
}

fn check_owner(owner: &str) -> Result<(), String> {
    let valid = (1..=OWNER_MAX).contains(&owner.len())
        && owner
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        && !owner.starts_with('-')
        && !owner.ends_with('-');
    if valid {
        Ok(())
    } else {
        Err("The owner must be 1 to 39 letters, digits or hyphens, and cannot start or end with a hyphen.".into())
    }
}

fn check_name(name: &str) -> Result<(), String> {
    if name.to_ascii_lowercase().ends_with(".git") {
        return Err("Leave out the .git at the end: write owner/name.".into());
    }
    let valid = (1..=NAME_MAX).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
        && name != "."
        && name != "..";
    if valid {
        Ok(())
    } else {
        Err("The repository name must be 1 to 100 letters, digits, dots, hyphens or underscores, and cannot be . or ..".into())
    }
}

/// Checks a branch name against the `git check-ref-format` rules. Fails with
/// a sentence saying what is wrong.
pub fn check_branch(branch: &str) -> Result<(), String> {
    if branch.is_empty() {
        return Err("Enter a branch name.".into());
    }
    if branch.len() > BRANCH_MAX {
        return Err("The branch name is longer than 255 bytes.".into());
    }
    if branch
        .chars()
        .any(|c| c.is_control() || matches!(c, ' ' | '~' | '^' | ':' | '?' | '*' | '[' | '\\'))
    {
        return Err(
            "A branch name cannot contain spaces, control characters or any of ~ ^ : ? * [ \\"
                .into(),
        );
    }
    if branch.contains("..") || branch.contains("@{") || branch == "@" {
        return Err("A branch name cannot contain .. or @{ and cannot be @ alone.".into());
    }
    if branch.starts_with('-') {
        return Err("A branch name cannot start with a hyphen.".into());
    }
    if branch.starts_with('/') || branch.ends_with('/') || branch.contains("//") {
        return Err("A branch name cannot start or end with / or contain //.".into());
    }
    if branch.ends_with('.') {
        return Err("A branch name cannot end with a dot.".into());
    }
    if branch
        .split('/')
        .any(|part| part.starts_with('.') || part.ends_with(".lock"))
    {
        return Err(
            "No part of a branch name between slashes can start with a dot or end with .lock."
                .into(),
        );
    }
    Ok(())
}

/// Percent-encodes `text` for one path segment or query value: unreserved
/// characters (RFC 3986 section 2.3) stay, every other byte becomes `%XX`, so
/// `/`, `&`, `=`, `#` and `%` cannot change the request's shape.
pub(crate) fn encode(text: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            out.push(char::from(byte));
        } else {
            out.push('%');
            out.push(char::from(HEX[usize::from(byte >> 4)]));
            out.push(char::from(HEX[usize::from(byte & 0x0f)]));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_plain_owner_and_name_parse_and_print_back() {
        let repo = RepoName::parse(" octo-org/my.site_2 ").unwrap();
        assert_eq!(repo.owner(), "octo-org");
        assert_eq!(repo.name(), "my.site_2");
        assert_eq!(repo.to_string(), "octo-org/my.site_2");
    }

    #[test]
    fn hostile_or_malformed_repository_names_are_refused() {
        for text in [
            "",
            "octo",
            "../..",
            "a/b/c",
            "%2e%2e/x",
            "octo/%2e%2e",
            "octo/.",
            "octo/..",
            "-octo/site",
            "octo-/site",
            "oc to/site",
            "octo/si te",
            "octo/si\nte",
            "octo/",
            "/site",
            "octo/site?x=1",
            "octo/site#x",
            "ok\u{e9}/site",
        ] {
            assert!(RepoName::parse(text).is_err(), "{text:?} was accepted");
        }
        assert!(RepoName::parse(&format!("{}/x", "a".repeat(40))).is_err());
        assert!(RepoName::parse(&format!("a/{}", "x".repeat(101))).is_err());
        assert!(RepoName::parse(&format!("{}/{}", "a".repeat(39), "x".repeat(100))).is_ok());
    }

    #[test]
    fn a_trailing_dot_git_is_refused_with_a_hint_to_leave_it_out() {
        let message = RepoName::parse("octo/site.git").unwrap_err();
        assert!(message.contains("Leave out the .git"), "{message}");
        assert!(RepoName::parse("octo/site.GIT").is_err());
    }

    #[test]
    fn ordinary_branch_names_pass() {
        for branch in [
            "main",
            "release/1.2",
            "feat/x-y_z",
            "v1.0",
            "a.b/c",
            "caf\u{e9}",
        ] {
            assert_eq!(check_branch(branch), Ok(()), "{branch}");
        }
    }

    #[test]
    fn branch_names_git_refuses_are_refused() {
        for branch in [
            "",
            "../..",
            "a/../b",
            "a..b",
            "main\n",
            "ma\tin",
            "ma in",
            "-main",
            "/main",
            "main/",
            "a//b",
            ".hidden",
            "a/.hidden",
            "a.lock",
            "a/b.lock/c",
            "main.",
            "@",
            "a@{1}",
            "a~1",
            "a^2",
            "a:b",
            "a?",
            "a*",
            "a[b",
            "a\\b",
            "a\u{7f}",
        ] {
            assert!(check_branch(branch).is_err(), "{branch:?} was accepted");
        }
        assert!(check_branch(&"a".repeat(256)).is_err());
        assert!(check_branch(&"a".repeat(255)).is_ok());
    }

    #[test]
    fn a_percent_escape_in_a_branch_is_encoded_again_so_it_never_reads_as_dots() {
        // git allows `%`, so `%2e%2e` passes the check; the encoder is what
        // stops the server from reading it as `..`.
        assert_eq!(check_branch("%2e%2e"), Ok(()));
        assert_eq!(encode("%2e%2e"), "%252e%252e");
    }

    #[test]
    fn encoding_keeps_unreserved_characters_and_escapes_the_rest() {
        assert_eq!(encode("release/1.2"), "release%2F1.2");
        assert_eq!(encode("a-b_c.d~e"), "a-b_c.d~e");
        assert_eq!(encode("a&b=c#d e"), "a%26b%3Dc%23d%20e");
        assert_eq!(encode("caf\u{e9}"), "caf%C3%A9");
    }
}
