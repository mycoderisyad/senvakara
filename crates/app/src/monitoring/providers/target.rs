//! Where a provider component points: the stored locator of a component of
//! kind `provider_deployment`, `managed_database` or `repository`, parsed
//! and checked. A locator holds names and ids only, never a token.
//!
//! | Locator                              | Kind                |
//! |--------------------------------------|---------------------|
//! | `vercel:<project id or name>`        | provider_deployment |
//! | `cloudflare-worker:<account>/<name>` | provider_deployment |
//! | `cloudflare-pages:<account>/<name>`  | provider_deployment |
//! | `cloudflare-zone:<zone id>`          | provider_deployment |
//! | `supabase:<project ref>`             | managed_database    |
//! | `github:<owner>/<repository>`        | repository          |

use senvakara_adapters_github::RepoName;
use senvakara_monitor_core::model::ComponentKind;

use crate::monitoring::connections::ProviderKind;

/// The longest name or id part of a locator.
const MAX_PART: usize = 200;

/// A parsed provider locator.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Target {
    Vercel { project: String },
    Worker { account: String, script: String },
    Pages { account: String, project: String },
    Zone { zone: String },
    Supabase { project: String },
    Github { repo: RepoName },
}

/// Ids and names: letters, digits and `-_.`.
fn part(text: &str) -> Option<String> {
    let ok = !text.is_empty()
        && text.len() <= MAX_PART
        && text
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'));
    ok.then(|| text.to_string())
}

fn pair(text: &str) -> Option<(String, String)> {
    let (first, second) = text.split_once('/')?;
    Some((part(first)?, part(second)?))
}

impl Target {
    pub(crate) fn parse(locator: &str) -> Option<Target> {
        let (scheme, rest) = locator.split_once(':')?;
        match scheme {
            "vercel" => Some(Target::Vercel {
                project: part(rest)?,
            }),
            "cloudflare-worker" => {
                pair(rest).map(|(account, script)| Target::Worker { account, script })
            }
            "cloudflare-pages" => {
                pair(rest).map(|(account, project)| Target::Pages { account, project })
            }
            "cloudflare-zone" => Some(Target::Zone { zone: part(rest)? }),
            "supabase" => Some(Target::Supabase {
                project: part(rest)?,
            }),
            "github" => RepoName::parse(rest)
                .ok()
                .map(|repo| Target::Github { repo }),
            _ => None,
        }
    }

    pub(crate) fn to_text(&self) -> String {
        match self {
            Target::Vercel { project } => format!("vercel:{project}"),
            Target::Worker { account, script } => format!("cloudflare-worker:{account}/{script}"),
            Target::Pages { account, project } => format!("cloudflare-pages:{account}/{project}"),
            Target::Zone { zone } => format!("cloudflare-zone:{zone}"),
            Target::Supabase { project } => format!("supabase:{project}"),
            Target::Github { repo } => format!("github:{repo}"),
        }
    }

    /// The component kind this target is.
    pub(crate) fn kind(&self) -> ComponentKind {
        match self {
            Target::Supabase { .. } => ComponentKind::ManagedDatabase,
            Target::Github { .. } => ComponentKind::Repository,
            _ => ComponentKind::ProviderDeployment,
        }
    }

    /// The provider whose connection this target needs; `None` for GitHub,
    /// which uses the signed-in GitHub account.
    pub(crate) fn provider(&self) -> Option<ProviderKind> {
        match self {
            Target::Vercel { .. } => Some(ProviderKind::Vercel),
            Target::Worker { .. } | Target::Pages { .. } | Target::Zone { .. } => {
                Some(ProviderKind::Cloudflare)
            }
            Target::Supabase { .. } => Some(ProviderKind::Supabase),
            Target::Github { .. } => None,
        }
    }

    /// The provider's name in lower case, as the Deploys tab shows it.
    pub(crate) fn provider_name(&self) -> &'static str {
        match self.provider() {
            Some(kind) => kind.as_str(),
            None => "github",
        }
    }
}
