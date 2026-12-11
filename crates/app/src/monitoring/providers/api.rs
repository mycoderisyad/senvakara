//! The provider calls the monitoring service makes, behind one trait so the
//! service is tested with a fake. [`Live`] is the real one: the adapters of
//! `senvakara-adapters-providers`, one client per provider for the app's
//! lifetime so their request budgets and rate-limit memory hold.
//! Blocking: every method runs on the blocking pool.

use senvakara_adapters_providers::cloudflare::Cloudflare;
use senvakara_adapters_providers::https::Token;
use senvakara_adapters_providers::supabase::Supabase;
use senvakara_adapters_providers::vercel::Vercel;
use senvakara_adapters_providers::{Error as PError, TokenCheck};

use crate::monitoring::connections::ProviderKind;

/// What the service asks of the providers.
pub(crate) trait ProviderApi: Send + Sync {
    /// Checks a token before it is saved: owner, expiry, permissions the
    /// app needs that were refused.
    fn check(
        &self,
        kind: ProviderKind,
        token: &Token,
        scope: Option<&str>,
    ) -> Result<TokenCheck, PError>;
}

/// The adapters, one client each.
pub(crate) struct Live {
    vercel: Vercel,
    cloudflare: Cloudflare,
    supabase: Supabase,
}

impl Live {
    pub(crate) fn new() -> Live {
        Live {
            vercel: Vercel::new(),
            cloudflare: Cloudflare::new(),
            supabase: Supabase::new(),
        }
    }
}

impl ProviderApi for Live {
    fn check(
        &self,
        kind: ProviderKind,
        token: &Token,
        scope: Option<&str>,
    ) -> Result<TokenCheck, PError> {
        match kind {
            ProviderKind::Vercel => self.vercel.check_token(token, scope),
            ProviderKind::Cloudflare => self.cloudflare.check_token(token, scope),
            ProviderKind::Supabase => self.supabase.check_token(token, scope),
        }
    }
}
