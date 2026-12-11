//! Provider data of the Monitoring section (MON-IMPL-24..27, ADR-046):
//! the calls to Vercel, Cloudflare and Supabase go through [`ProviderApi`],
//! made once per app so the adapters' budgets hold.

mod api;

pub(crate) use api::{Live, ProviderApi};

use std::sync::{Arc, OnceLock};

/// The section's provider state inside `monitoring::Service`.
#[derive(Default)]
pub(crate) struct State {
    api: OnceLock<Arc<dyn ProviderApi>>,
}

impl State {
    /// The provider calls: the adapters, made on first use.
    pub(crate) fn api(&self) -> Arc<dyn ProviderApi> {
        self.api.get_or_init(|| Arc::new(Live::new())).clone()
    }

    /// Puts a fake in place of the adapters; only before the first use.
    #[cfg(test)]
    pub(crate) fn set_api(&self, api: Arc<dyn ProviderApi>) {
        let _ = self.api.set(api);
    }
}
