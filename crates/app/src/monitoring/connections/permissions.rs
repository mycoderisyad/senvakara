//! What to tick when creating a token, per provider, from MONITORING §9.1
//! and the permission names the adapters' token checks report. The
//! Connections screen shows it before the token is pasted.

use serde::Serialize;

use super::ProviderKind;

/// How to make a token the app can use with one provider.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ProviderPermissions {
    pub provider: ProviderKind,
    /// Where the token is created.
    pub where_to_create: &'static str,
    /// What to choose or tick, one line each.
    pub tick: &'static [&'static str],
    /// What the scope field of the connection is called, for its placeholder.
    pub scope_label: &'static str,
    /// What the scope field of the connection takes.
    pub scope_hint: &'static str,
    /// A limit of the provider the user should know.
    pub note: &'static str,
}

const VERCEL: ProviderPermissions = ProviderPermissions {
    provider: ProviderKind::Vercel,
    where_to_create: "Vercel: Account Settings, Tokens, Create Token.",
    tick: &[
        "Scope: the team that owns the projects, or your personal account.",
        "Expiration: the shortest you are willing to renew.",
    ],
    scope_label: "Team id (optional)",
    scope_hint: "The team id (team_...) when the token is for a team; empty for your account.",
    note: "Vercel has no read-only token. Senvakara only reads with it, keeps it in \
           Credential Manager and sends it only to api.vercel.com.",
};

const CLOUDFLARE: ProviderPermissions = ProviderPermissions {
    provider: ProviderKind::Cloudflare,
    where_to_create: "Cloudflare: My Profile, API Tokens, Create Token, Custom token.",
    tick: &[
        "Account: Workers Scripts Read.",
        "Account: Pages Read.",
        "Account: Account Analytics Read.",
        "Account: Workers Observability Read.",
        "Zone: Zone Read.",
        "Zone: Analytics Read.",
    ],
    scope_label: "Account id (optional)",
    scope_hint: "The account id the token is for; empty to use the first account it reaches.",
    note: "Tick only Read permissions: the token is then read-only. Grouped firewall \
           events need the Pro plan; Workers Logs are kept 7 days.",
};

const SUPABASE: ProviderPermissions = ProviderPermissions {
    provider: ProviderKind::Supabase,
    where_to_create: "Supabase: Account, Access Tokens, Generate new token.",
    tick: &[
        "Projects (read).",
        "Usage analytics (read).",
        "Logs (read).",
    ],
    scope_label: "Project ref (optional)",
    scope_hint: "The project ref to check the token against; empty to use the first project.",
    note: "Logs are kept 1 day on Free and 7 days on Pro, and one read covers at \
           most 24 hours. The metrics endpoint is in beta.",
};

/// What to tick for `provider`.
pub fn permissions(provider: ProviderKind) -> &'static ProviderPermissions {
    match provider {
        ProviderKind::Vercel => &VERCEL,
        ProviderKind::Cloudflare => &CLOUDFLARE,
        ProviderKind::Supabase => &SUPABASE,
    }
}
