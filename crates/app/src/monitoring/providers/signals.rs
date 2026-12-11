//! The rule signals a provider component gives (MON-IMPL-29): read through
//! the same cached calls as the screens, so a poll for alerts costs no
//! more than the screen that is open anyway.
//!
//! | Signal                               | From                           |
//! |--------------------------------------|--------------------------------|
//! | `deploy.state`                       | newest Vercel or Cloudflare deployment |
//! | `database.health`                    | Supabase health of all services |
//! | `ci.last_conclusion`                 | newest finished run of the default branch |
//! | `security.critical_dependency_alerts`| open critical Dependabot alerts |
//!
//! Nothing is observed when the data is unavailable or the run has not
//! finished, so a rule waits (or enters No data) instead of judging a gap.

use senvakara_monitor_core::rules::Value;
use senvakara_storage::ComponentRecord;

use super::data::{deployments, health, security, AlertList};
use super::{Ctx, Target};

pub(crate) const DEPLOY_STATE: &str = "deploy.state";
pub(crate) const DATABASE_HEALTH: &str = "database.health";
pub(crate) const CI_LAST_CONCLUSION: &str = "ci.last_conclusion";
pub(crate) const CRITICAL_DEPENDENCY_ALERTS: &str = "security.critical_dependency_alerts";

/// The signals a component with this locator can give.
pub(crate) fn offered(locator: &str) -> &'static [&'static str] {
    match Target::parse(locator) {
        Some(Target::Vercel { .. } | Target::Worker { .. } | Target::Pages { .. }) => {
            &[DEPLOY_STATE]
        }
        Some(Target::Supabase { .. }) => &[DATABASE_HEALTH],
        Some(Target::Github { .. }) => &[CI_LAST_CONCLUSION, CRITICAL_DEPENDENCY_ALERTS],
        Some(Target::Zone { .. }) | None => &[],
    }
}

/// One value of a provider signal, with what "jump to cause" opens: the
/// deployment id or the run's page.
pub(crate) struct Reading {
    pub signal: &'static str,
    pub value: Value,
    pub detail: Option<String>,
}

/// The values of the signals of `component` that `needed` asks for.
pub(crate) fn read(
    ctx: &Ctx<'_>,
    component: &ComponentRecord,
    needed: &dyn Fn(&str) -> bool,
) -> Vec<Reading> {
    let mut values = Vec::new();
    for signal in offered(&component.locator) {
        if !needed(signal) {
            continue;
        }
        let value = match *signal {
            DEPLOY_STATE => deployments(ctx, component)
                .ok()
                .and_then(|items| items.into_iter().next())
                .map(|newest| (Value::Text(newest.state), Some(newest.id))),
            DATABASE_HEALTH => health(ctx, component)
                .ok()
                .filter(|view| view.overall != "unknown")
                .map(|view| (Value::Text(view.overall), None)),
            CI_LAST_CONCLUSION => deployments(ctx, component)
                .ok()
                .and_then(|items| items.into_iter().next())
                .filter(|run| !matches!(run.state.as_str(), "queued" | "in_progress"))
                .map(|run| (Value::Text(run.state), run.url)),
            CRITICAL_DEPENDENCY_ALERTS => match security(ctx, component) {
                Ok(view) => match view.dependabot {
                    AlertList::Listed { items, .. } => {
                        let critical = items
                            .iter()
                            .filter(|a| {
                                a.severity
                                    .as_deref()
                                    .is_some_and(|s| s.eq_ignore_ascii_case("critical"))
                            })
                            .count();
                        Some((Value::Number(critical as f64), None))
                    }
                    _ => None,
                },
                Err(_) => None,
            },
            _ => None,
        };
        if let Some((value, detail)) = value {
            values.push(Reading {
                signal,
                value,
                detail,
            });
        }
    }
    values
}
