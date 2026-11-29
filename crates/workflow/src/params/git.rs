//! Checks for the GitHub settings (ADR-032): a repository as `owner/name` and
//! a branch name. Both values reach a git URL, a git ref and an API path, so
//! they are kept to what GitHub and git accept, and narrower where that costs
//! nothing.

const MAX_OWNER_LEN: usize = 39;
const MAX_REPO_NAME_LEN: usize = 100;
const MAX_BRANCH_LEN: usize = 255;
const SHELL_SYMBOLS: &str = "$`'\";&|<>()!";

/// `owner/name`. Conservative on purpose: the owner follows GitHub's rule
/// for account names (letters, digits and inner hyphens, up to 39) and the
/// name takes letters, digits, `.`, `_` and `-` (up to 100), which is all
/// GitHub keeps of a new repository name. A pasted address or a `.git`
/// ending gets its own sentence, because both are easy mistakes.
pub(super) fn github_repo(label: &str, s: &str) -> Result<(), String> {
    let lower = s.to_ascii_lowercase();
    let looks_like_address = ["http://", "https://", "git@", "ssh://", "github.com"]
        .iter()
        .any(|p| lower.starts_with(p));
    if looks_like_address {
        return Err(format!(
            "{label} takes owner/name, not an address: type it as octo-org/shop-api"
        ));
    }
    if lower.ends_with(".git") {
        return Err(format!(
            "{label} is owner/name without .git at the end: leave the .git out"
        ));
    }
    let ok = match s.split_once('/') {
        Some((owner, name)) => owner_ok(owner) && name_ok(name),
        None => false,
    };
    if ok {
        Ok(())
    } else {
        Err(format!(
            "{label} must be owner/name, for example octo-org/shop-api (the owner takes letters, digits and -, the name also . and _)"
        ))
    }
}

fn owner_ok(owner: &str) -> bool {
    (1..=MAX_OWNER_LEN).contains(&owner.len())
        && !owner.starts_with('-')
        && !owner.ends_with('-')
        && owner.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
}

fn name_ok(name: &str) -> bool {
    (1..=MAX_REPO_NAME_LEN).contains(&name.len())
        && name != "."
        && name != ".."
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

/// A branch name as `git check-ref-format --branch` takes it, with no
/// leading `-` so it can never read as an option. Narrower than git on
/// purpose: no quotes or shell symbols, which no ordinary branch holds and
/// which would make a log line or a pasted command read wrong.
pub(super) fn git_branch(label: &str, s: &str) -> Result<(), String> {
    if branch_ok(s) {
        Ok(())
    } else {
        Err(format!(
            "{label} must be a git branch name such as main or release/2.0 (no spaces, quotes or shell symbols, no .., none of ~ ^ : ? * [ \\, and no / at either end)"
        ))
    }
}

fn branch_ok(s: &str) -> bool {
    let chars_ok = !s.chars().any(|c| {
        c.is_control()
            || matches!(c, ' ' | '~' | '^' | ':' | '?' | '*' | '[' | '\\')
            || SHELL_SYMBOLS.contains(c)
    });
    let components_ok = s
        .split('/')
        .all(|part| !part.is_empty() && !part.starts_with('.') && !part.ends_with(".lock"));
    !s.is_empty()
        && s.len() <= MAX_BRANCH_LEN
        && chars_ok
        && components_ok
        && s != "@"
        && !s.contains("..")
        && !s.contains("@{")
        && !s.starts_with('-')
        && !s.ends_with('.')
}
